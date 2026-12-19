use core::{num::NonZeroU128, str::FromStr};
use std::collections::{BTreeMap, BTreeSet};

use crate::{
    AnimationPresetChange, AnimationPresetEntry, AnimationPresetStateMessage, AudioMeterChannel,
    AudioMetersMessage, CapabilityReportMessage, CapabilityReportSummary, CodecError,
    CommandMessage, CommandPayload, CommandResult, DiagnosticsRequest, DiagnosticsResponse,
    DurableEventBatch, DurableGap, EditHistoryStatus, EditLockScope, EditLockStatus,
    EngineIdentity, ErrorMessage, EventCursor, EventMessage, EventPayload, FadeToBlackPosition,
    FadeToBlackState, GradeChange, GradeEntry, GradeStateMessage, HandshakeOutcome,
    HandshakeRequest, HandshakeResponse, HeartbeatAcknowledgementMessage, HeartbeatMessage,
    InputAudioMeters, InputAudioStripStatus, LiveInputSource, MAX_ANIMATION_PRESETS,
    MAX_AUDIO_METER_CHANNELS, MAX_GRADE_STATES, MAX_MEDIA_STATES, ManualTransitionKind,
    ManualTransitionPosition, ManualTransitionState, ManualTransitionStatus, MediaStateMessage,
    MonitorFrameMessage, MonitorFrameOrigin, MonitorTap, OverlayStatus, PlaylistOperation,
    PlaylistStateMessage, ResumeCursor, RuntimeEventMessage, RuntimeFailureDisposition,
    RuntimeLifecycleEvent, SceneAnimationStateMessage, SceneLayoutStateMessage,
    ScenePreviewRequest, ServerIdentity, SnapshotMessage, SnapshotReason, StingerAudioPolicy,
    StingerMissingMediaFallback, StingerReadiness, StingerStatus, StreamLocalStatus,
    StreamStatusMessage, StreamStatusSample, StructuredError, TitleAnimationStateMessage,
    TitleFieldStatus, TitleLayoutStateMessage, TitlePreviewFrameMessage, TitlePreviewRequest,
    TitleStateMessage, WireGradeSource, WireInputId, WireMessage, WireOutputId,
    WireOverlayChannelId, WireRecorderSlot, WireSceneLayerId, WireStingerSlotId,
    WireStreamTargetId, WireTitleElementId,
};

use super::animation::{
    decode_animation_phase, decode_animation_preset, decode_clip, decode_motion,
    decode_preview_sample, validate_animation_inputs, validate_phase_frames, validate_preview_part,
    validate_preview_size,
};
use super::grade::{
    decode_cube_kind, decode_grade, decode_lut_data, parse_grade_id, validate_grade_name,
    validate_lut_size, validate_preset_name,
};
use super::layout::decode_layout;
use super::media::{
    EventOperationFields, FieldSource, decode_media_events, decode_media_operation,
    decode_media_status, operation_payload_name,
};
use super::playlist::{
    decode_frame_rate, decode_optional_entry, decode_playlist_entries, decode_playlist_start,
    decode_playlist_state, parse_playlist_loop,
};
use super::scene_layout::{
    decode_layout_scenes, decode_scene_clip, decode_scene_layout, decode_scene_list,
    parse_canonical_scene,
};
use super::title::{
    decode_title_field_exposure, decode_title_field_names, decode_title_field_revisions,
    decode_title_fields, decode_title_phase, decode_title_phases, decode_title_summaries,
    decode_title_timeline, parse_title_air_requirement, parse_title_preview_policy,
    validate_title_name, validate_title_phase,
};
use super::transition::{
    decode_auto_transition_kind, decode_favorite, decode_favorite_slot, decode_favorites,
};
use super::value::{
    parse_canonical_input, parse_canonical_u64, parse_client_type, parse_durable_events,
    parse_field_issues, parse_input_ids, parse_input_statuses, parse_output_statuses,
    parse_recording_statuses, parse_role, parse_runtime_domains, parse_stream_realized_state,
    parse_stream_statuses, parse_string_list, parse_version, unescape,
};
use super::{
    MAX_FIELD_NAME_BYTES, MAX_FIELD_VALUE_BYTES, MAX_FIELDS_PER_MESSAGE, MAX_LINE_BYTES,
    MAX_LIST_ITEMS, MAX_MESSAGES_PER_PUSH, MAX_STREAM_LOCAL_SEGMENTS,
    MAX_STREAM_LOCAL_TARGET_DURATION_MS, MAX_STREAM_SAMPLES, decode_rgba, validate_edit_history,
    validate_locked_inputs, validate_new_input_name, validate_overlay_duration,
    validate_request_id,
};

/// Decodes exactly one newline-terminated wire record.
///
/// Unknown fields are rejected by the exact-current contract.
///
/// # Errors
///
/// Returns a [`CodecError`] for invalid framing, escaping, required fields,
/// field values, or message types.
#[allow(clippy::too_many_lines)] // one dispatch over every message type
pub fn decode_line(line: &str) -> Result<WireMessage, CodecError> {
    if line.len() > MAX_LINE_BYTES {
        return Err(CodecError::LineTooLong);
    }
    let Some(record) = line.strip_suffix('\n') else {
        return Err(CodecError::MissingNewline);
    };
    if record.contains('\n') || record.contains('\r') {
        return Err(CodecError::MultipleLines);
    }
    let mut parts = record.split('\t');
    let kind = parts
        .next()
        .filter(|kind| !kind.is_empty())
        .ok_or(CodecError::InvalidRecord)?;
    let mut fields = Fields::parse(parts)?;
    let message = match kind {
        "command" => WireMessage::Command(decode_command(&mut fields)?),
        "command_result" => WireMessage::CommandResult(decode_result(&mut fields)?),
        "snapshot" => WireMessage::Snapshot(decode_snapshot(&mut fields)?),
        "event" => WireMessage::Event(decode_event(&mut fields)?),
        "handshake_request" => {
            WireMessage::HandshakeRequest(decode_handshake_request(&mut fields)?)
        }
        "handshake_response" => {
            WireMessage::HandshakeResponse(decode_handshake_response(&mut fields)?)
        }
        "durable_event_batch" => WireMessage::DurableEventBatch(decode_durable_batch(&mut fields)?),
        "durable_gap" => WireMessage::DurableGap(decode_durable_gap(&mut fields)?),
        "runtime_event" => WireMessage::RuntimeEvent(decode_runtime_event(&mut fields)?),
        "heartbeat" => WireMessage::Heartbeat(decode_heartbeat(&mut fields)?),
        "heartbeat_acknowledgement" => {
            WireMessage::HeartbeatAcknowledgement(decode_heartbeat_acknowledgement(&mut fields)?)
        }
        "audio_meters" => WireMessage::AudioMeters(decode_audio_meters(&mut fields)?),
        "stream_status" => WireMessage::StreamStatus(decode_stream_status(&mut fields)?),
        "recorder_status" => WireMessage::RecorderStatus(crate::RecorderStatusMessage {
            server: decode_server_identity(&mut fields)?,
            sequence: fields.canonical_required("sequence")?,
            samples: super::recorder_status::decode_samples(&fields.required("recorders")?)?,
        }),
        "source_sync_status" => WireMessage::SourceSyncStatus(crate::SourceSyncStatusMessage {
            server: decode_server_identity(&mut fields)?,
            sequence: fields.canonical_required("sequence")?,
            sources: super::source_sync::decode_samples("sources", &fields.required("sources")?)?,
        }),
        "health_status" => WireMessage::HealthStatus(crate::HealthStatusMessage {
            server: decode_server_identity(&mut fields)?,
            sequence: fields.canonical_required("sequence")?,
            request_id: fields
                .optional("request_id")
                .map(|request_id| validate_request_id(&request_id).map(|()| request_id))
                .transpose()?,
            health: decode_health(&mut fields)?,
        }),
        "health_alert_request" => {
            WireMessage::HealthAlertRequest(decode_health_alert_request(&mut fields)?)
        }
        "monitor_frame" => WireMessage::MonitorFrame(decode_monitor_frame(&mut fields)?),
        "scope_report" => WireMessage::ScopeReport(decode_scope_report(&mut fields)?),
        "input_thumbnail_subscription" => {
            WireMessage::InputThumbnailSubscription(crate::InputThumbnailSubscription {
                enabled: fields.boolean("enabled")?,
            })
        }
        "input_thumbnail" => WireMessage::InputThumbnail(decode_input_thumbnail(&mut fields)?),
        "capability_report" => {
            WireMessage::CapabilityReport(decode_capability_report(&mut fields)?)
        }
        "diagnostics_request" => {
            WireMessage::DiagnosticsRequest(decode_diagnostics_request(&mut fields)?)
        }
        "diagnostics_response" => {
            WireMessage::DiagnosticsResponse(decode_diagnostics_response(&mut fields)?)
        }
        "project_recovery_status" => {
            WireMessage::ProjectRecoveryStatus(decode_project_recovery_status(&mut fields)?)
        }
        "project_recovery_request" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            let token = fields.required("operation")?;
            let operation = crate::ProjectRecoveryOperation::from_token(&token).ok_or(
                CodecError::InvalidField {
                    field: "operation",
                    value: token,
                },
            )?;
            WireMessage::ProjectRecoveryRequest(crate::ProjectRecoveryRequest {
                protocol,
                request_id,
                operation,
            })
        }
        "project_recovery_response" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::ProjectRecoveryResponse(crate::ProjectRecoveryResponse {
                protocol,
                request_id,
                status: decode_project_recovery_status(&mut fields)?,
                written_generation: fields.canonical_optional("written_generation")?,
                saved_revision: fields.canonical_optional("saved_revision")?,
            })
        }
        "project_bundle_request" => {
            WireMessage::ProjectBundleRequest(decode_project_bundle_request(&mut fields)?)
        }
        "project_bundle_response" => {
            WireMessage::ProjectBundleResponse(decode_project_bundle_response(&mut fields)?)
        }
        "project_switch_request" => {
            WireMessage::ProjectSwitchRequest(decode_project_switch_request(&mut fields)?)
        }
        "project_switch_response" => {
            WireMessage::ProjectSwitchResponse(decode_project_switch_response(&mut fields)?)
        }
        "clock_control_request" => {
            WireMessage::ClockControlRequest(decode_clock_control_request(&mut fields)?)
        }
        "clock_control_response" => {
            WireMessage::ClockControlResponse(decode_clock_control_response(&mut fields)?)
        }
        "ptz_presets_request" => {
            WireMessage::PtzPresetsRequest(decode_ptz_presets_request(&mut fields)?)
        }
        "ptz_presets_response" => {
            WireMessage::PtzPresetsResponse(decode_ptz_presets_response(&mut fields)?)
        }
        "error" => WireMessage::Error(decode_error_message(&mut fields)?),
        "alias_effects_request" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::AliasEffectsRequest(crate::AliasEffectsRequest {
                protocol,
                request_id,
                input: fields.canonical_input("input")?,
            })
        }
        "alias_effects_response" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::AliasEffectsResponse(crate::AliasEffectsResponse {
                protocol,
                request_id,
                input: fields.canonical_input("input")?,
                effects: super::scene_layout::decode_effect_list(&fields.required("effects")?)?,
            })
        }
        "multiview_request" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            let action = fields.required("action")?;
            let operation = match action.as_str() {
                "status" => crate::MultiviewOperation::Status,
                "clear" => crate::MultiviewOperation::Clear {
                    slot: super::multiview::parse_slot(&fields.required("slot")?)?,
                },
                "set" => {
                    let slot = super::multiview::parse_slot(&fields.required("slot")?)?;
                    let name = fields.required("name")?;
                    let columns = fields.parse_required("columns")?;
                    let rows = fields.parse_required("rows")?;
                    let sources = super::multiview::decode_sources(&fields.required("sources")?)?;
                    let confidence =
                        super::multiview::parse_confidence(&fields.required("confidence")?)?;
                    let confidence_display = super::multiview::parse_confidence_display(
                        &fields.required("confidence_display")?,
                    )?;
                    let overlays_value = fields.required("overlays")?;
                    let overlays = overlays_value
                        .parse::<u8>()
                        .ok()
                        .and_then(crate::WireMultiviewOverlays::from_bits)
                        .ok_or(CodecError::InvalidField {
                            field: "overlays",
                            value: overlays_value,
                        })?;
                    let audio_meters =
                        super::multiview::decode_audio_meters(&fields.required("audio_meters")?)?;
                    let definition = crate::WireMultiviewDefinition {
                        name,
                        columns,
                        rows,
                        sources,
                        confidence,
                        confidence_display,
                        overlays,
                        audio_meters,
                    };
                    super::multiview::validate_definition(&definition)?;
                    crate::MultiviewOperation::Set { slot, definition }
                }
                "preview" => {
                    let slot = super::multiview::parse_slot(&fields.required("slot")?)?;
                    let view = super::multiview::parse_view(&fields.required("view")?)?;
                    let x = super::multiview::decode_coordinate(&fields.required("x")?)?;
                    let y = super::multiview::decode_coordinate(&fields.required("y")?)?;
                    let width = super::multiview::decode_coordinate(&fields.required("width")?)?;
                    let height = super::multiview::decode_coordinate(&fields.required("height")?)?;
                    validate_preview_size(width, height)?;
                    if x >= width {
                        return Err(CodecError::InvalidField {
                            field: "x",
                            value: x.to_string(),
                        });
                    }
                    if y >= height {
                        return Err(CodecError::InvalidField {
                            field: "y",
                            value: y.to_string(),
                        });
                    }
                    crate::MultiviewOperation::Preview {
                        slot,
                        view,
                        x,
                        y,
                        width,
                        height,
                    }
                }
                _ => {
                    return Err(CodecError::InvalidField {
                        field: "action",
                        value: action,
                    });
                }
            };
            WireMessage::MultiviewRequest(crate::MultiviewRequest {
                protocol,
                request_id,
                operation,
            })
        }
        "multiview_response" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            let slots = super::multiview::decode_slots(&fields.required("multiviews")?)?;
            let selected = fields
                .optional("selected")
                .map(|value| {
                    parse_canonical_input(&value).ok_or(CodecError::InvalidField {
                        field: "selected",
                        value,
                    })
                })
                .transpose()?;
            WireMessage::MultiviewResponse(crate::MultiviewResponse {
                protocol,
                request_id,
                slots,
                selected,
                error: fields.optional("error"),
            })
        }
        "multiview_frame_request" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            let slot = super::multiview::parse_slot(&fields.required("slot")?)?;
            let view = super::multiview::parse_view(&fields.required("view")?)?;
            let width = decode_preview_dimension(&mut fields, "width")?;
            let height = decode_preview_dimension(&mut fields, "height")?;
            validate_preview_size(width, height)?;
            WireMessage::MultiviewFrameRequest(crate::MultiviewFrameRequest {
                protocol,
                request_id,
                slot,
                view,
                width,
                height,
            })
        }
        "multiview_frame" => WireMessage::MultiviewFrame(decode_multiview_frame(&mut fields)?),
        "title_row_source_request" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            let input = fields.canonical_input("input")?;
            let action = fields.required("action")?;
            let operation = match action.as_str() {
                "start" => {
                    let path = fields.required("path")?;
                    if path.is_empty() || path.len() > 512 || path.chars().any(char::is_control) {
                        return Err(CodecError::InvalidField {
                            field: "path",
                            value: path,
                        });
                    }
                    let interval_ms: u32 = fields.parse_required("interval_ms")?;
                    if !(250..=3_600_000).contains(&interval_ms) {
                        return Err(CodecError::InvalidField {
                            field: "interval_ms",
                            value: interval_ms.to_string(),
                        });
                    }
                    crate::TitleRowSourceOperation::Start {
                        path,
                        interval_ms,
                        keep_live: fields.boolean("keep_live")?,
                    }
                }
                "stop" => crate::TitleRowSourceOperation::Stop,
                "status" => crate::TitleRowSourceOperation::Status,
                _ => {
                    return Err(CodecError::InvalidField {
                        field: "action",
                        value: action,
                    });
                }
            };
            WireMessage::TitleRowSourceRequest(crate::TitleRowSourceRequest {
                protocol,
                request_id,
                input,
                operation,
            })
        }
        "title_row_source_response" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            let input = fields.canonical_input("input")?;
            WireMessage::TitleRowSourceResponse(crate::TitleRowSourceResponse {
                protocol,
                request_id,
                input,
                active: fields.boolean("active")?,
                path: fields.optional("path"),
                interval_ms: fields
                    .optional("interval_ms")
                    .map(|value| {
                        value.parse::<u32>().map_err(|_| CodecError::InvalidField {
                            field: "interval_ms",
                            value: value.clone(),
                        })
                    })
                    .transpose()?,
                keep_live: fields.boolean("keep_live")?,
                applied_rows: fields.parse_required("applied_rows")?,
                error: fields.optional("error"),
            })
        }
        "title_row_cursor_request" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            let input = fields.canonical_input("input")?;
            let action = fields.required("action")?;
            let operation = match action.as_str() {
                "load" => crate::TitleRowCursorOperation::Load {
                    edge: super::title_cursor::decode_edge(fields.required("edge")?)?,
                    rows: super::title_cursor::decode_rows(&fields.required("rows")?)?,
                },
                "navigate" => {
                    let navigation = match fields.required("navigation")?.as_str() {
                        "first" => crate::TitleRowCursorNavigation::First,
                        "last" => crate::TitleRowCursorNavigation::Last,
                        "next" => crate::TitleRowCursorNavigation::Next,
                        "previous" => crate::TitleRowCursorNavigation::Previous,
                        "index" => {
                            let index: u64 = fields.canonical_required("index")?;
                            let index =
                                u32::try_from(index).map_err(|_| CodecError::InvalidField {
                                    field: "index",
                                    value: index.to_string(),
                                })?;
                            crate::TitleRowCursorNavigation::Index { index }
                        }
                        other => {
                            return Err(CodecError::InvalidField {
                                field: "navigation",
                                value: other.to_owned(),
                            });
                        }
                    };
                    crate::TitleRowCursorOperation::Navigate { navigation }
                }
                "select_where" => {
                    let key = fields.required("key")?;
                    let value = fields.required("value")?;
                    super::title_cursor::validate_select_where(&key, &value)?;
                    crate::TitleRowCursorOperation::SelectWhere { key, value }
                }
                "clear" => crate::TitleRowCursorOperation::Clear,
                "stage" => crate::TitleRowCursorOperation::Stage {
                    policy: parse_title_preview_policy(fields.required("policy")?)?,
                },
                "bind" => crate::TitleRowCursorOperation::Bind {
                    base_revision: fields.canonical_required("base_revision")?,
                    require: parse_title_air_requirement(fields.required("require")?)?,
                    keep_live: fields.boolean("keep_live")?,
                },
                "status" => crate::TitleRowCursorOperation::Status,
                _ => {
                    return Err(CodecError::InvalidField {
                        field: "action",
                        value: action,
                    });
                }
            };
            WireMessage::TitleRowCursorRequest(crate::TitleRowCursorRequest {
                protocol,
                request_id,
                input,
                operation,
            })
        }
        "title_row_cursor_response" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            let input = fields.canonical_input("input")?;
            let loaded = fields.boolean("loaded")?;
            let edge = super::title_cursor::decode_edge(fields.required("edge")?)?;
            let rows: u64 = fields.canonical_required("rows")?;
            let rows = u32::try_from(rows).map_err(|_| CodecError::InvalidField {
                field: "rows",
                value: rows.to_string(),
            })?;
            let selected = fields
                .optional("selected")
                .map(|value| {
                    let parsed: u64 =
                        parse_canonical_u64(&value).ok_or(CodecError::InvalidField {
                            field: "selected",
                            value: value.clone(),
                        })?;
                    u32::try_from(parsed).map_err(|_| CodecError::InvalidField {
                        field: "selected",
                        value,
                    })
                })
                .transpose()?;
            let row = super::title::decode_title_row(&fields.required("row")?)?;
            let response = crate::TitleRowCursorResponse {
                protocol,
                request_id,
                input,
                loaded,
                edge,
                rows,
                selected,
                row,
                error: fields.optional("error"),
            };
            super::title_cursor::validate_response(&response)?;
            WireMessage::TitleRowCursorResponse(response)
        }
        "title_preview_state_request" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::TitlePreviewStateRequest(crate::TitlePreviewStateRequest {
                protocol,
                request_id,
                input: fields.canonical_input("input")?,
            })
        }
        "title_preview_state_response" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            let input = fields.canonical_input("input")?;
            let policy = parse_title_preview_policy(fields.required("policy")?)?;
            let preview_revision = fields.canonical_required("preview_revision")?;
            let title_field_revision = fields.canonical_required("title_field_revision")?;
            let on_air = fields.boolean("on_air")?;
            let preview_live_values =
                super::title::decode_preview_values(&fields.required("preview_live")?)?;
            let staged_base = fields.optional("staged_base_revision");
            let staged_changes = fields.optional("staged_changes");
            let staged = match (staged_base, staged_changes) {
                (Some(base), Some(changes)) => Some(crate::TitlePreviewStaged {
                    base_revision: parse_canonical_u64(&base).ok_or(CodecError::InvalidField {
                        field: "staged_base_revision",
                        value: base,
                    })?,
                    changes: super::title::decode_preview_changes(&changes)?,
                }),
                (None, None) => None,
                _ => {
                    return Err(CodecError::InvalidField {
                        field: "staged_base_revision",
                        value: "staged fields must appear together".to_owned(),
                    });
                }
            };
            WireMessage::TitlePreviewStateResponse(crate::TitlePreviewStateResponse {
                protocol,
                request_id,
                input,
                policy,
                preview_revision,
                title_field_revision,
                on_air,
                live: preview_live_values,
                staged,
            })
        }
        "scoreboard_state_request" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::ScoreboardStateRequest(crate::ScoreboardStateRequest {
                protocol,
                request_id,
                input: fields.canonical_input("input")?,
            })
        }
        "scoreboard_state_response" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            let input = fields.canonical_input("input")?;
            let frame = fields.canonical_required("frame")?;
            let state = if fields.boolean("present")? {
                let revision = fields.canonical_required("revision")?;
                let number = |fields: &mut Fields, name: &'static str| -> Result<u64, CodecError> {
                    fields.canonical_required(name)
                };
                let home = crate::ScoreboardTeamStatus {
                    name: fields.required("home_name")?,
                    abbreviation: fields.required("home_abbreviation")?,
                    score: u32::try_from(number(&mut fields, "home_score")?).map_err(|_| {
                        CodecError::InvalidField {
                            field: "home_score",
                            value: "out of range".to_owned(),
                        }
                    })?,
                    player: fields.optional("home_player"),
                    roster: super::scoreboard::decode_strings(
                        &fields.required("home_roster")?,
                        "home_roster",
                    )?,
                };
                let away = crate::ScoreboardTeamStatus {
                    name: fields.required("away_name")?,
                    abbreviation: fields.required("away_abbreviation")?,
                    score: u32::try_from(number(&mut fields, "away_score")?).map_err(|_| {
                        CodecError::InvalidField {
                            field: "away_score",
                            value: "out of range".to_owned(),
                        }
                    })?,
                    player: fields.optional("away_player"),
                    roster: super::scoreboard::decode_strings(
                        &fields.required("away_roster")?,
                        "away_roster",
                    )?,
                };
                let period = u16::try_from(number(&mut fields, "period")?).map_err(|_| {
                    CodecError::InvalidField {
                        field: "period",
                        value: "out of range".to_owned(),
                    }
                })?;
                let format = |value: String, field: &'static str| {
                    crate::ScoreboardClockFormat::from_token(&value)
                        .ok_or(CodecError::InvalidField { field, value })
                };
                let clock = crate::ScoreboardClockStatus {
                    value_ms: number(&mut fields, "clock_value_ms")?,
                    display: fields.required("clock_display")?,
                    running: fields.boolean("clock_running")?,
                    format: format(fields.required("clock_format")?, "clock_format")?,
                };
                let shot_value = fields.optional("shot_clock_value_ms");
                let shot_display = fields.optional("shot_clock_display");
                let shot_running = fields.optional("shot_clock_running");
                let shot_format = fields.optional("shot_clock_format");
                let shot_clock = match (shot_value, shot_display, shot_running, shot_format) {
                    (Some(value), Some(display), Some(running), Some(format_value)) => {
                        let value =
                            parse_canonical_u64(&value).ok_or(CodecError::InvalidField {
                                field: "shot_clock_value_ms",
                                value,
                            })?;
                        let running = match running.as_str() {
                            "0" => false,
                            "1" => true,
                            _ => {
                                return Err(CodecError::InvalidField {
                                    field: "shot_clock_running",
                                    value: running,
                                });
                            }
                        };
                        Some(crate::ScoreboardClockStatus {
                            value_ms: value,
                            display,
                            running,
                            format: format(format_value, "shot_clock_format")?,
                        })
                    }
                    (None, None, None, None) => None,
                    _ => {
                        return Err(CodecError::InvalidField {
                            field: "shot_clock_value_ms",
                            value: "shot clock fields must appear together".to_owned(),
                        });
                    }
                };
                Some(crate::ScoreboardState {
                    revision,
                    home,
                    away,
                    period,
                    clock,
                    shot_clock,
                })
            } else {
                None
            };
            WireMessage::ScoreboardStateResponse(crate::ScoreboardStateResponse {
                protocol,
                request_id,
                input,
                frame,
                state,
            })
        }
        "crawl_state_request" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::CrawlStateRequest(crate::CrawlStateRequest {
                protocol,
                request_id,
                input: fields.canonical_input("input")?,
            })
        }
        "crawl_state_response" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::CrawlStateResponse(crate::CrawlStateResponse {
                protocol,
                request_id,
                input: fields.canonical_input("input")?,
                frame: fields.canonical_required("frame")?,
                distance_px: fields.canonical_required("distance_px")?,
                texts: super::scoreboard::decode_strings(
                    &fields.required("crawl_texts")?,
                    "crawl_texts",
                )?,
                document: fields.optional("document"),
            })
        }
        "frozen_still_request" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::FrozenStillRequest(crate::FrozenStillRequest {
                protocol,
                request_id,
                input: fields.canonical_input("input")?,
            })
        }
        "frozen_still_response" => {
            let protocol = fields.required("protocol")?;
            let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
                field: "protocol",
                value: protocol,
            })?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            let input = fields.canonical_input("input")?;
            let width: u32 = fields.parse_required("width")?;
            let height: u32 = fields.parse_required("height")?;
            if width == 0 || height == 0 {
                return Err(CodecError::InvalidField {
                    field: "width",
                    value: format!("{width}x{height}"),
                });
            }
            WireMessage::FrozenStillResponse(crate::FrozenStillResponse {
                protocol,
                request_id,
                input,
                width,
                height,
                asset_uri: fields.required("asset_uri")?,
                path: fields.required("path")?,
            })
        }
        "title_state" => WireMessage::TitleState(decode_title_state(&mut fields)?),
        "title_phases" => WireMessage::TitlePhases(crate::TitlePhasesMessage {
            frame: fields.canonical_required("frame")?,
            titles: decode_title_phases(&fields.required("titles")?)?,
        }),
        "playlist_state" => WireMessage::PlaylistState(decode_playlist_state_record(&mut fields)?),
        "grade_state" => WireMessage::GradeState(decode_grade_state(&mut fields)?),
        "title_animation_state" => {
            WireMessage::TitleAnimationState(decode_title_animation_state(&mut fields)?)
        }
        "title_layout_state" => {
            WireMessage::TitleLayoutState(decode_title_layout_state(&mut fields)?)
        }
        "scene_animation_state" => {
            WireMessage::SceneAnimationState(decode_scene_animation_state(&mut fields)?)
        }
        "scene_layout_state" => {
            WireMessage::SceneLayoutState(decode_scene_layout_state(&mut fields)?)
        }
        "title_preview_request" => {
            WireMessage::TitlePreviewRequest(decode_title_preview_request(&mut fields)?)
        }
        "title_preview_frame" => {
            WireMessage::TitlePreviewFrame(decode_title_preview_frame(&mut fields)?)
        }
        "scene_preview_request" => {
            WireMessage::ScenePreviewRequest(decode_scene_preview_request(&mut fields)?)
        }
        "scene_preview_frame" => {
            WireMessage::ScenePreviewFrame(decode_title_preview_frame(&mut fields)?)
        }
        "replay_preview_request" => {
            WireMessage::ReplayPreviewRequest(decode_replay_preview_request(&mut fields)?)
        }
        "replay_preview_frame" => {
            WireMessage::ReplayPreviewFrame(decode_title_preview_frame(&mut fields)?)
        }
        "animation_preset_state" => {
            WireMessage::AnimationPresetState(decode_animation_preset_state(&mut fields)?)
        }
        "audio_strip_dsp_state" => {
            WireMessage::AudioStripDspState(crate::AudioStripDspStateMessage {
                revision: fields.canonical_required("revision")?,
                input: fields.canonical_input("input")?,
                chain: super::audio_mixer::decode_chain("chain", &fields.required("chain")?)?,
            })
        }
        "audio_strip_send_state" => {
            let sends = fields.required("sends")?;
            WireMessage::AudioStripSendState(crate::AudioStripSendStateMessage {
                revision: fields.canonical_required("revision")?,
                input: fields.canonical_input("input")?,
                sends: fm_types::audio_bus::AudioSends::from_token(&sends).ok_or(
                    CodecError::InvalidField {
                        field: "sends",
                        value: sends,
                    },
                )?,
            })
        }
        "display_inventory_request" => {
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::DisplayInventoryRequest(crate::DisplayInventoryRequest { request_id })
        }
        "capture_devices_request" => {
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::CaptureDevicesRequest(crate::CaptureDevicesRequest { request_id })
        }
        "capture_devices" => {
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::CaptureDevices(crate::CaptureDevicesMessage {
                request_id,
                inventory: super::capture::decode_inventory(&mut fields)?,
            })
        }
        "system_audio_devices_request" => {
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::SystemAudioDevicesRequest(crate::SystemAudioDevicesRequest { request_id })
        }
        "replay_status" => {
            let server = decode_server_identity(&mut fields)?;
            let sequence = fields.canonical_required("sequence")?;
            let message = super::replay::decode_status(server, sequence, &mut fields)?;
            if let Some(request_id) = &message.request_id {
                validate_request_id(request_id)?;
            }
            WireMessage::ReplayStatus(Box::new(message))
        }
        "audio_plugin_status_request" => {
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::AudioPluginStatusRequest(super::audio_plugins::decode_request(
                request_id,
                &mut fields,
            )?)
        }
        "audio_plugin_status" => {
            let server = decode_server_identity(&mut fields)?;
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::AudioPluginStatus(Box::new(super::audio_plugins::decode_status(
                server,
                request_id,
                &mut fields,
            )?))
        }
        "replay_status_request" => {
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::ReplayStatusRequest(crate::ReplayStatusRequest { request_id })
        }
        "reel_status" => {
            let server = decode_server_identity(&mut fields)?;
            let sequence = fields.canonical_required("sequence")?;
            let message = super::reel::decode_status(server, sequence, &mut fields)?;
            if let Some(request_id) = &message.request_id {
                validate_request_id(request_id)?;
            }
            WireMessage::ReelStatus(Box::new(message))
        }
        "reel_status_request" => {
            let request = super::reel::decode_request(&mut fields)?;
            validate_request_id(&request.request_id)?;
            WireMessage::ReelStatusRequest(request)
        }
        "screen_capture_targets_request" => {
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::ScreenCaptureTargetsRequest(crate::ScreenCaptureTargetsRequest {
                request_id,
            })
        }
        "screen_capture_pick_request" => {
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::ScreenCapturePickRequest(crate::ScreenCapturePickRequest {
                request_id,
                input: fields.canonical_input("input")?,
            })
        }
        "screen_capture_targets" => {
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::ScreenCaptureTargets(crate::ScreenCaptureTargetsMessage {
                request_id,
                inventory: super::screen_capture::decode_inventory(&mut fields)?,
            })
        }
        "system_audio_devices" => {
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::SystemAudioDevices(crate::SystemAudioDevicesMessage {
                request_id,
                inventory: super::system_audio::decode_inventory(&mut fields)?,
            })
        }
        "audio_output_devices_request" => {
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::AudioOutputDevicesRequest(crate::AudioOutputDevicesRequest { request_id })
        }
        "audio_output_devices" => {
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::AudioOutputDevices(crate::AudioOutputDevicesMessage {
                request_id,
                inventory: super::audio_output::decode_inventory(&mut fields)?,
            })
        }
        "web_access_request" => {
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::WebAccessRequest(crate::WebAccessRequest {
                request_id,
                action: super::web_access::decode_action(&mut fields)?,
            })
        }
        "web_access" => {
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            let refusal = super::web_access::decode_refusal(fields.optional("refusal"))?;
            let gateway = match fields.required("gateway")?.as_str() {
                "0" => None,
                "1" => Some(super::web_access::decode_gateway(&mut fields)?),
                other => {
                    return Err(CodecError::InvalidField {
                        field: "gateway",
                        value: other.to_owned(),
                    });
                }
            };
            WireMessage::WebAccess(crate::WebAccessMessage {
                request_id,
                refusal,
                gateway,
            })
        }
        "display_inventory" => {
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            WireMessage::DisplayInventory(crate::DisplayInventoryMessage {
                request_id,
                inventory: super::display_output::decode_inventory(&mut fields)?,
            })
        }
        "cue_list_state" => WireMessage::CueListState(crate::CueListStateMessage {
            revision: fields.canonical_required("revision")?,
            frame: fields.canonical_required("frame")?,
            list: super::cue::decode_list(&mut fields)?,
        }),
        "shortcut_state" => WireMessage::ShortcutState(crate::ShortcutStateMessage {
            revision: fields.canonical_required("revision")?,
            shortcut: super::shortcut::decode_status(&mut fields)?,
        }),
        "script_state" => WireMessage::ScriptState(crate::ScriptStateMessage {
            revision: fields.canonical_required("revision")?,
            script: super::script::decode_status(&mut fields)?,
            run: super::script::decode_run(&fields.required("run")?)?,
        }),
        "still_state" => WireMessage::StillState(crate::StillStateMessage {
            revision: fields.canonical_required("revision")?,
            input: fields.canonical_input("input")?,
            source: {
                let kind = fields.required("kind")?;
                super::still::decode_project_source(&kind, &mut fields)?.ok_or(
                    CodecError::InvalidField {
                        field: "kind",
                        value: kind,
                    },
                )?
            },
            status: super::still::decode_page_status(&mut fields)?,
        }),
        "slideshow_slides_request" => {
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            let input = fields.canonical_input("input")?;
            let offset = fields.canonical_u32("offset")?;
            let limit = fields.canonical_u32("limit")?;
            super::still::check_window(offset, limit)?;
            WireMessage::SlideshowSlidesRequest(crate::SlideshowSlidesRequest {
                request_id,
                input,
                offset,
                limit,
            })
        }
        "slideshow_slides" => {
            let request_id = fields.required("request_id")?;
            validate_request_id(&request_id)?;
            let input = fields.canonical_input("input")?;
            let generation = fields.canonical_required("generation")?;
            let offset = fields.canonical_u32("offset")?;
            let total = fields.canonical_u32("total")?;
            let slides = super::still::decode_slides(&fields.required("slides")?)?;
            if total as usize > crate::MAX_SLIDESHOW_SLIDES
                || (!slides.is_empty()
                    && u64::from(offset) + slides.len() as u64 > u64::from(total))
            {
                return Err(CodecError::InvalidField {
                    field: "total",
                    value: total.to_string(),
                });
            }
            WireMessage::SlideshowSlides(crate::SlideshowSlidesMessage {
                request_id,
                input,
                generation,
                offset,
                total,
                slides,
            })
        }
        "media_list_state" => WireMessage::MediaListState(crate::MediaListStateMessage {
            revision: fields.canonical_required("revision")?,
            status: super::media_list::decode_status(&mut fields)?,
        }),
        "media_state" => WireMessage::MediaState(MediaStateMessage {
            revision: fields.canonical_required("revision")?,
            frame: fields.canonical_required("frame")?,
            status: decode_media_status(&mut |name| fields.required(name))?,
        }),
        "paged_state" => WireMessage::PagedState(crate::PagedStateMessage {
            revision: fields.canonical_required("revision")?,
            status: super::paged::decode_status(&mut fields)?,
        }),
        "paged_page_request" => {
            WireMessage::PagedPageRequest(super::paged::decode_request(&mut fields)?)
        }
        "paged_page" => WireMessage::PagedPage(super::paged::decode_page(&mut fields)?),
        _ => return Err(CodecError::UnknownMessage(kind.to_owned())),
    };
    fields.finish()?;
    Ok(message)
}

#[derive(Clone, Debug, Default)]
pub struct LineDecoder {
    buffer: Vec<u8>,
}

impl LineDecoder {
    #[must_use]
    pub const fn new() -> Self {
        Self { buffer: Vec::new() }
    }

    /// Adds an arbitrary stream chunk and returns every complete record.
    ///
    /// # Errors
    ///
    /// Returns a [`CodecError`] for an oversized, non-UTF-8, or malformed
    /// record. Successfully decoded earlier records are not returned when a
    /// later record in the same chunk fails.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<WireMessage>, CodecError> {
        let mut messages = Vec::new();
        for part in chunk.split_inclusive(|byte| *byte == b'\n') {
            if self.buffer.len() + part.len() > MAX_LINE_BYTES {
                self.buffer.clear();
                return Err(CodecError::LineTooLong);
            }
            self.buffer.extend_from_slice(part);
            if part.last() == Some(&b'\n') {
                if messages.len() == MAX_MESSAGES_PER_PUSH {
                    self.buffer.clear();
                    return Err(CodecError::TooManyMessages);
                }
                let Ok(line) = core::str::from_utf8(&self.buffer) else {
                    self.buffer.clear();
                    return Err(CodecError::InvalidUtf8);
                };
                let decoded = decode_line(line);
                self.buffer.clear();
                let message = decoded?;
                messages.push(message);
            } else if self.buffer.len() == MAX_LINE_BYTES {
                self.buffer.clear();
                return Err(CodecError::LineTooLong);
            }
        }
        Ok(messages)
    }

    /// Verifies that the stream ended at a record boundary.
    ///
    /// # Errors
    ///
    /// Returns [`CodecError::TrailingData`] when an incomplete record remains.
    pub fn finish(self) -> Result<(), CodecError> {
        if self.buffer.is_empty() {
            Ok(())
        } else {
            Err(CodecError::TrailingData)
        }
    }
}

struct Fields(BTreeMap<String, String>);

impl FieldSource for Fields {
    fn required(&mut self, name: &'static str) -> Result<String, CodecError> {
        Self::required(self, name)
    }

    fn optional(&mut self, name: &'static str) -> Option<String> {
        Self::optional(self, name)
    }
}

impl Fields {
    fn parse<'a>(parts: impl Iterator<Item = &'a str>) -> Result<Self, CodecError> {
        let mut fields = BTreeMap::new();
        for part in parts {
            if fields.len() == MAX_FIELDS_PER_MESSAGE {
                return Err(CodecError::TooManyFields);
            }
            let (name, value) = part.split_once('=').ok_or(CodecError::InvalidRecord)?;
            if name.len() > MAX_FIELD_NAME_BYTES {
                return Err(CodecError::FieldNameTooLong);
            }
            if value.len() > MAX_FIELD_VALUE_BYTES {
                return Err(CodecError::FieldValueTooLong);
            }
            if name.is_empty() || name.bytes().any(|byte| !valid_field_byte(byte)) {
                return Err(CodecError::InvalidRecord);
            }
            if fields.contains_key(name) {
                return Err(CodecError::DuplicateField(name.to_owned()));
            }
            let value = unescape(value)?;
            fields.insert(name.to_owned(), value);
        }
        Ok(Self(fields))
    }

    fn required(&mut self, name: &'static str) -> Result<String, CodecError> {
        self.0.remove(name).ok_or(CodecError::MissingField(name))
    }

    fn optional(&mut self, name: &'static str) -> Option<String> {
        self.0.remove(name)
    }

    fn parse_required<T: FromStr>(&mut self, name: &'static str) -> Result<T, CodecError> {
        let value = self.required(name)?;
        value
            .parse()
            .map_err(|_| CodecError::InvalidField { field: name, value })
    }

    fn parse_optional<T: FromStr>(&mut self, name: &'static str) -> Result<Option<T>, CodecError> {
        self.optional(name)
            .map(|value| {
                value
                    .parse()
                    .map_err(|_| CodecError::InvalidField { field: name, value })
            })
            .transpose()
    }

    fn boolean(&mut self, name: &'static str) -> Result<bool, CodecError> {
        let value = self.required(name)?;
        match value.as_str() {
            "0" => Ok(false),
            "1" => Ok(true),
            _ => Err(CodecError::InvalidField { field: name, value }),
        }
    }

    /// Parses an optional canonical decimal (no sign, no leading zero).
    fn canonical_optional(&mut self, name: &'static str) -> Result<Option<u64>, CodecError> {
        self.optional(name)
            .map(|value| {
                parse_canonical_u64(&value).ok_or(CodecError::InvalidField { field: name, value })
            })
            .transpose()
    }

    /// Parses a required canonical decimal that fits a `u32`.
    fn canonical_u32(&mut self, name: &'static str) -> Result<u32, CodecError> {
        let value = self.required(name)?;
        parse_canonical_u64(&value)
            .and_then(|parsed| u32::try_from(parsed).ok())
            .ok_or(CodecError::InvalidField { field: name, value })
    }

    /// Parses a required canonical decimal (no sign, no leading zero).
    fn canonical_required(&mut self, name: &'static str) -> Result<u64, CodecError> {
        let value = self.required(name)?;
        parse_canonical_u64(&value).ok_or(CodecError::InvalidField { field: name, value })
    }

    fn input(&mut self, name: &'static str) -> Result<WireInputId, CodecError> {
        let value = self.required(name)?;
        parse_input(&value).ok_or(CodecError::InvalidField { field: name, value })
    }

    /// Parses a required canonical nonzero input identifier.
    fn canonical_input(&mut self, name: &'static str) -> Result<WireInputId, CodecError> {
        let value = self.required(name)?;
        parse_canonical_input(&value).ok_or(CodecError::InvalidField { field: name, value })
    }

    fn canonical_scene(&mut self, name: &'static str) -> Result<crate::WireSceneId, CodecError> {
        let value = self.required(name)?;
        parse_canonical_scene(&value).ok_or(CodecError::InvalidField { field: name, value })
    }

    fn finish(self) -> Result<(), CodecError> {
        self.0
            .into_keys()
            .next()
            .map_or(Ok(()), |name| Err(CodecError::UnknownField(name)))
    }
}

const fn valid_field_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

fn decode_identity(fields: &mut Fields) -> Result<EngineIdentity, CodecError> {
    Ok(EngineIdentity {
        engine_id: fields.required("engine_id")?,
        state_epoch: fields.parse_required("state_epoch")?,
        log_id: fields.required("log_id")?,
    })
}

fn decode_cursor(fields: &mut Fields) -> Result<EventCursor, CodecError> {
    Ok(EventCursor {
        engine: decode_identity(fields)?,
        revision: fields.parse_required("revision")?,
    })
}

fn decode_command(fields: &mut Fields) -> Result<CommandMessage, CodecError> {
    let value = fields.required("protocol")?;
    let protocol = parse_version(&value).ok_or(CodecError::InvalidField {
        field: "protocol",
        value,
    })?;
    let payload_name = fields.required("payload")?;
    let payload = decode_command_payload(fields, payload_name)?;
    Ok(CommandMessage {
        protocol,
        id: fields.required("id")?,
        idempotency_key: fields.required("idempotency_key")?,
        expected_revision: fields.parse_optional("expected_revision")?,
        deadline_ms: fields.parse_optional("deadline_ms")?,
        payload,
    })
}

/// Decodes the input catalogue commands: reorder, rename, add, and remove.
fn decode_input_catalogue_command(
    fields: &mut Fields,
    payload_name: &str,
) -> Result<CommandPayload, CodecError> {
    Ok(match payload_name {
        "input_reorder" => CommandPayload::ReorderInputs {
            inputs: parse_input_ids(&fields.required("inputs")?)?,
        },
        "input_rename" => CommandPayload::RenameInput {
            input: fields.input("input")?,
            name: fields.required("name")?,
        },
        "input_add" => CommandPayload::AddInput {
            input: fields.canonical_input("input")?,
            name: decode_new_input_name(fields)?,
            source: decode_live_input_source(fields)?,
        },
        _ => CommandPayload::RemoveInput {
            input: fields.canonical_input("input")?,
        },
    })
}

#[allow(clippy::too_many_lines)] // one dispatch over every command payload
fn decode_command_payload(
    fields: &mut Fields,
    payload_name: String,
) -> Result<CommandPayload, CodecError> {
    Ok(match payload_name.as_str() {
        catalogue @ ("input_reorder" | "input_rename" | "input_add" | "input_remove") => {
            decode_input_catalogue_command(fields, catalogue)?
        }
        "input_audio_strip" => CommandPayload::SetInputAudioStrip {
            input: fields.input("input")?,
            gain_millidb: fields.parse_required("gain_millidb")?,
            balance_basis_points: fields.parse_required("balance_basis_points")?,
            pan_basis_points: fields.parse_required("pan_basis_points")?,
            muted: fields.boolean("muted")?,
            soloed: fields.boolean("soloed")?,
            follow_video: fields.boolean("follow_video")?,
            delay_samples: fields.parse_required("delay_samples")?,
            sends: {
                let value = fields.required("sends")?;
                fm_types::audio_bus::AudioSends::from_token(&value).ok_or(
                    CodecError::InvalidField {
                        field: "sends",
                        value,
                    },
                )?
            },
        },
        "select_preview" => CommandPayload::SelectPreview {
            input: fields.input("input")?,
        },
        "cut" => CommandPayload::Cut,
        "fade" => CommandPayload::Fade {
            duration_frames: fields.parse_required("duration_frames")?,
        },
        "alpha_fade" => CommandPayload::AlphaFade {
            duration_frames: fields.parse_required("duration_frames")?,
        },
        "slide" => CommandPayload::Slide {
            duration_frames: fields.parse_required("duration_frames")?,
        },
        "zoom" => CommandPayload::Zoom {
            duration_frames: fields.parse_required("duration_frames")?,
        },
        "transition" => CommandPayload::Transition {
            kind: decode_auto_transition_kind(fields.required("kind")?, "kind")?,
            duration_frames: fields.parse_required("duration_frames")?,
        },
        lifecycle @ ("input_duplicate"
        | "input_replace_source"
        | "input_category_set"
        | "input_color_set"
        | "input_pause_set"
        | "input_close_set"
        | "input_categories_set"
        | "input_import_batch"
        | "inputs_remove") => CommandPayload::InputLifecycle(
            super::input_lifecycle::decode_lifecycle_operation(lifecycle, fields)?
                .expect("every listed payload is a lifecycle operation"),
        ),
        mixer @ ("audio_strip_label"
        | "audio_strip_group"
        | "audio_group_name"
        | "audio_group_level"
        | "audio_group_solo"
        | "audio_group_parent"
        | "audio_solo_mode"
        | "audio_monitor_device"
        | "audio_monitor_level"
        | "audio_strip_dsp"
        | "audio_loudness_reset"
        | "audio_aux_bus_name"
        | "audio_aux_bus_level"
        | "audio_aux_bus_dsp"
        | "audio_aux_bus_device"
        | "audio_aux_bus_omt"
        | "audio_output_bus"
        | "audio_output_mix_minus"
        | "audio_plugin_chain") => CommandPayload::AudioMixer(
            super::audio_mixer::decode_operation(mixer, fields)?
                .expect("every listed payload is a mixer operation"),
        ),
        "fade_to_black_output" => CommandPayload::SetFadeToBlackOutput {
            output: decode_output(fields, "output")?,
            affected: fields.boolean("affected")?,
        },
        "fade_to_black_output_duration" => CommandPayload::SetFadeToBlackOutputDuration {
            output: decode_output(fields, "output")?,
            duration_frames: super::audio_mixer::decode_optional_duration(
                fields.required("duration_frames")?,
            )?,
        },
        "fade_to_black_curve" => CommandPayload::SetFadeToBlackCurve {
            curve: super::audio_mixer::decode_curve(fields.required("curve")?)?,
        },
        "set_safe_area_guides" => CommandPayload::SetSafeAreaGuides {
            guides: parse_safe_area_guides(fields, "guides")?,
        },
        "set_scope_monitor" => CommandPayload::SetScopeMonitor {
            settings: parse_scope_monitor(fields, "settings")?,
        },
        "set_display_output" => CommandPayload::SetDisplayOutput {
            slot: super::display_output::decode_slot(fields)?,
            config: Box::new(super::display_output::decode_config(fields)?),
        },
        "clear_display_output" => CommandPayload::ClearDisplayOutput {
            slot: super::display_output::decode_slot(fields)?,
        },
        "set_logical_output" => {
            let config = super::logical_output::decode_config(fields)?;
            CommandPayload::SetLogicalOutput {
                slot: config.slot,
                config: Box::new(config),
            }
        }
        "clear_logical_output" => CommandPayload::ClearLogicalOutput {
            slot: super::logical_output::decode_slot(fields)?,
        },
        "set_secondary_mix" => {
            let config = super::secondary_mix::decode_config(fields)?;
            CommandPayload::SetSecondaryMix {
                number: config.number,
                config: Box::new(config),
            }
        }
        "clear_secondary_mix" => CommandPayload::ClearSecondaryMix {
            number: super::secondary_mix::decode_number(fields)?,
        },
        "secondary_mix_cut" => CommandPayload::SecondaryMixCut {
            number: super::secondary_mix::decode_number(fields)?,
        },
        "secondary_mix_transition" => CommandPayload::SecondaryMixTransition {
            number: super::secondary_mix::decode_number(fields)?,
            kind: super::transition::decode_auto_transition_kind(fields.required("kind")?, "kind")?,
            duration_frames: fields.parse_required("duration_frames")?,
        },
        "secondary_mix_fade_to_black" => CommandPayload::SecondaryMixFadeToBlack {
            number: super::secondary_mix::decode_number(fields)?,
            active: fields.boolean("active")?,
            duration_frames: fields.parse_required("duration_frames")?,
        },
        "secondary_mix_tbar_start" => CommandPayload::SecondaryMixStartTBar {
            number: super::secondary_mix::decode_number(fields)?,
            kind: super::transition::decode_auto_transition_kind(fields.required("kind")?, "kind")?,
        },
        "secondary_mix_tbar_position" => {
            let value = fields.required("position_basis_points")?;
            let basis_points = value.parse().map_err(|_| CodecError::InvalidField {
                field: "position_basis_points",
                value: value.clone(),
            })?;
            let position = crate::ManualTransitionPosition::new(basis_points).ok_or(
                CodecError::InvalidField {
                    field: "position_basis_points",
                    value,
                },
            )?;
            CommandPayload::SecondaryMixSetTBarPosition {
                number: super::secondary_mix::decode_number(fields)?,
                position,
            }
        }
        "secondary_mix_tbar_commit" => CommandPayload::SecondaryMixCommitTBar {
            number: super::secondary_mix::decode_number(fields)?,
        },
        "secondary_mix_tbar_cancel" => CommandPayload::SecondaryMixCancelTBar {
            number: super::secondary_mix::decode_number(fields)?,
        },
        "set_input_video_delay" => {
            let entry = super::video_delay::decode_entry(fields)?;
            CommandPayload::SetInputVideoDelay {
                input: entry.input,
                frames: entry.frames,
            }
        }
        "set_input_freeze" => CommandPayload::SetInputFreeze {
            input: fields.input("input")?,
            frozen: fields.boolean("frozen")?,
        },
        "set_alias_effects" => CommandPayload::SetAliasEffects {
            input: fields.input("input")?,
            effects: super::scene_layout::decode_effect_list(&fields.required("effects")?)?,
        },
        replay if replay.starts_with("replay_") => {
            CommandPayload::Replay(super::replay::decode_operation(replay, fields)?.ok_or_else(
                || CodecError::InvalidField {
                    field: "payload",
                    value: replay.to_owned(),
                },
            )?)
        }
        reel if reel.starts_with("reel_") => {
            CommandPayload::Reel(super::reel::decode_operation(reel, fields)?.ok_or_else(|| {
                CodecError::InvalidField {
                    field: "payload",
                    value: reel.to_owned(),
                }
            })?)
        }
        "alert_rule_set" => CommandPayload::SetAlertRule(super::alert_rules::decode_set(fields)?),
        "live_lan_set" => {
            let (config, pin) = super::live_lan::decode_set(fields)?;
            CommandPayload::SetLiveLan { config, pin }
        }
        "script_set" => CommandPayload::SetScript {
            script: super::script::decode_script_id(fields)?,
            spec: Box::new(super::script::decode_spec(fields)?),
            position: super::value::decode_list_position(fields, crate::MAX_SCRIPTS)?,
        },
        "script_remove" => CommandPayload::RemoveScript {
            script: super::script::decode_script_id(fields)?,
        },
        "script_run" => CommandPayload::RunScript {
            script: super::script::decode_script_id(fields)?,
        },
        "shortcut_set" => CommandPayload::SetShortcut {
            shortcut: super::shortcut::decode_shortcut_id(fields)?,
            spec: Box::new(super::shortcut::decode_spec(fields)?),
            position: super::value::decode_list_position(fields, crate::MAX_SHORTCUTS)?,
        },
        "shortcut_remove" => CommandPayload::RemoveShortcut {
            shortcut: super::shortcut::decode_shortcut_id(fields)?,
        },
        "shortcut_fire" => CommandPayload::FireShortcut {
            shortcut: super::shortcut::decode_shortcut_id(fields)?,
            targets: super::cue::decode_targets(fields)?,
            value: super::shortcut::decode_fire_value(fields)?,
        },
        "script_stop" => CommandPayload::StopScript {
            runs: super::script::decode_run_list(fields)?,
        },
        "input_capture_set" => CommandPayload::SetCaptureSettings {
            input: fields.canonical_input("input")?,
            settings: Box::new(super::capture::decode_settings(fields)?),
        },
        "input_stream_set" => {
            let input = fields.canonical_input("input")?;
            let set = super::network_stream::decode_set(fields)?;
            CommandPayload::SetNetworkStream {
                input,
                url: set.url,
                settings: set.settings,
                stream_id: set.stream_id,
                stream_key: set.stream_key,
                passphrase: set.passphrase,
            }
        }
        layer if layer.starts_with("scene_layer_") => CommandPayload::SceneLayer(
            super::scene_layer::decode_scene_layer_edit(layer, fields)?.ok_or_else(|| {
                CodecError::InvalidField {
                    field: "payload",
                    value: layer.to_owned(),
                }
            })?,
        ),
        "scene_flatten_set" => CommandPayload::SetSceneFlatten {
            scene: fields.canonical_scene("scene")?,
            flatten: flatten_mode(fields)?,
        },
        "page_navigate" => CommandPayload::PageNavigate {
            input: fields.canonical_input("input")?,
            navigation: super::still::decode_navigation(fields)?,
        },
        "media_list" => {
            let (input, operation) = super::media_list::decode_command(fields)?;
            CommandPayload::MediaList { input, operation }
        }
        media if media.starts_with("media_") => {
            let input = fields.canonical_input("input")?;
            let operation =
                decode_media_operation(media, fields)?.ok_or_else(|| CodecError::InvalidField {
                    field: "payload",
                    value: media.to_owned(),
                })?;
            CommandPayload::Media { input, operation }
        }
        "transition_favorite_set" => CommandPayload::SetTransitionFavorite {
            slot: decode_favorite_slot(fields.required("slot")?, "slot")?,
            favorite: decode_favorite(&fields.required("favorite")?, "favorite")?,
        },
        "stinger" => {
            let number: u8 = fields.parse_required("slot")?;
            let slot = crate::WireStingerSlotId::new(number).ok_or(CodecError::InvalidField {
                field: "slot",
                value: number.to_string(),
            })?;
            CommandPayload::Stinger {
                slot,
                duration_frames: fields.parse_required("duration_frames")?,
            }
        }
        "configure_stinger" => decode_configure_stinger(fields)?,
        "remove_stinger" => CommandPayload::RemoveStinger {
            slot: decode_stinger_slot(fields)?,
        },
        overlay @ ("overlay_take" | "overlay_update" | "overlay_off" | "overlay_output"
        | "overlay_transition" | "overlay_appearance" | "overlay_queue"
        | "overlay_next") => decode_overlay_command(fields, overlay)?,
        stream @ ("stream_start" | "stream_stop") => decode_stream_command(fields, stream)?,
        "stream_retry" => CommandPayload::StreamRetry {
            target: super::stream_target::decode_target(fields)?,
        },
        "stream_start_all" => CommandPayload::StreamStartAll,
        "stream_stop_all" => CommandPayload::StreamStopAll,
        "stream_target_set" => {
            let set = super::stream_target::decode_set(fields)?;
            CommandPayload::SetStreamTarget {
                target: set.target,
                config: Box::new(set.config),
                stream_key: set.stream_key,
                srt_passphrase: set.srt_passphrase,
                position: set.position,
            }
        }
        "stream_target_remove" => CommandPayload::RemoveStreamTarget {
            target: super::stream_target::decode_target(fields)?,
        },

        record @ ("record_start" | "record_stop") => decode_record_command(fields, record)?,
        "wipe" => CommandPayload::Wipe {
            duration_frames: fields.parse_required("duration_frames")?,
        },
        "fade_to_black" => CommandPayload::FadeToBlack {
            active: fields.boolean("active")?,
            duration_frames: fields.parse_required("duration_frames")?,
        },
        manual @ ("manual_start" | "manual_position") => decode_manual_command(fields, manual)?,
        "manual_commit" => CommandPayload::CommitManualTransition,
        "manual_cancel" => CommandPayload::CancelManualTransition,
        edit @ ("undo" | "redo" | "edit_lock") => decode_edit_command(fields, edit)?,
        title @ ("title_fields"
        | "title_row"
        | "title_preview"
        | "scoreboard"
        | "crawl"
        | "title_take"
        | "title_off_air"
        | "title_field_exposure") => decode_title_command(fields, title)?,
        name if name.starts_with("title_animation_") => {
            decode_title_animation_command(fields, name)?
        }
        name if name.starts_with("scene_animation_") => {
            decode_scene_animation_command(fields, name)?
        }
        name if name.starts_with("playlist_") || name.starts_with("cue_") => {
            decode_playlist_command(fields, name)?
        }
        name if name.starts_with("grade_") => decode_grade_command(fields, name)?,
        name if name.starts_with("animation_preset_") => {
            decode_animation_preset_command(fields, name)?
        }
        _ => {
            return Err(CodecError::InvalidField {
                field: "payload",
                value: payload_name,
            });
        }
    })
}

/// Decodes the manual transition start and position commands.
fn decode_manual_command(fields: &mut Fields, name: &str) -> Result<CommandPayload, CodecError> {
    if name == "manual_start" {
        let value = fields.required("transition")?;
        let duration = if value.starts_with("stinger_") {
            Some(fields.parse_required("duration_frames")?)
        } else {
            None
        };
        let kind = crate::ManualTransitionKind::from_token(&value, duration).ok_or(
            CodecError::InvalidField {
                field: "transition",
                value,
            },
        )?;
        return Ok(CommandPayload::StartManualTransition { kind });
    }
    let value = fields.required("position_basis_points")?;
    let basis_points = value.parse().map_err(|_| CodecError::InvalidField {
        field: "position_basis_points",
        value: value.clone(),
    })?;
    let position =
        crate::ManualTransitionPosition::new(basis_points).ok_or(CodecError::InvalidField {
            field: "position_basis_points",
            value,
        })?;
    Ok(CommandPayload::SetManualTransitionPosition { position })
}

/// Decodes the playlist and cue list commands: list edits, controls, and
/// clock advances.
fn decode_playlist_command(fields: &mut Fields, name: &str) -> Result<CommandPayload, CodecError> {
    let operation = match name {
        "cue_list_set" => {
            return Ok(CommandPayload::SetCueList {
                list: super::cue::decode_list_id(fields)?,
                spec: Box::new(super::cue::decode_spec(fields)?),
                position: super::value::decode_list_position(fields, crate::MAX_CUE_LISTS)?,
            });
        }
        "cue_list_remove" => {
            return Ok(CommandPayload::RemoveCueList {
                list: super::cue::decode_list_id(fields)?,
            });
        }
        "cue_advance" => {
            // List 0 is the waiting script run (Protocol 2.62).
            return Ok(CommandPayload::CueAdvance {
                list: fields.canonical_required("list")?,
                frame: fields.canonical_required("frame")?,
            });
        }
        cue @ ("cue_go" | "cue_standby" | "cue_back" | "cue_skip" | "cue_stop" | "cue_reset"
        | "cue_arm" | "cue_disarm") => {
            let (list, operation) = super::cue::decode_operation(cue, fields)?
                .expect("every listed payload is a cue operation");
            return Ok(CommandPayload::CueControl { list, operation });
        }
        "playlist_set" => {
            return Ok(CommandPayload::SetPlaylist {
                loop_mode: parse_playlist_loop(fields.required("loop")?)?,
                entries: decode_playlist_entries(&fields.required("entries")?)?,
            });
        }
        "playlist_advance" => {
            return Ok(CommandPayload::PlaylistAdvance {
                frame: fields.canonical_required("frame")?,
            });
        }
        "playlist_start" => {
            let at = decode_playlist_start(fields.required("start")?)?;
            let from = decode_optional_entry("from", fields.required("from")?)?;
            PlaylistOperation::Start { at, from }
        }
        "playlist_stop" => PlaylistOperation::Stop,
        "playlist_pause" => PlaylistOperation::Pause,
        "playlist_resume" => PlaylistOperation::Resume,
        "playlist_next" => PlaylistOperation::Next,
        "playlist_previous" => PlaylistOperation::Previous,
        "playlist_jump" => PlaylistOperation::Jump {
            entry: fields.canonical_required("entry")?,
        },
        _ => {
            return Err(CodecError::InvalidField {
                field: "payload",
                value: name.to_owned(),
            });
        }
    };
    Ok(CommandPayload::PlaylistControl { operation })
}

/// Decodes the title commands: field save, take, and off-air.
fn decode_title_command(fields: &mut Fields, name: &str) -> Result<CommandPayload, CodecError> {
    let input = fields.canonical_input("input")?;
    Ok(match name {
        "title_fields" => CommandPayload::SetTitleFields {
            input,
            base_revision: fields.canonical_required("base_revision")?,
            require: parse_title_air_requirement(fields.required("require")?)?,
            fields: decode_title_fields(&fields.required("fields")?)?,
        },
        "title_row" => CommandPayload::SetTitleRow {
            input,
            base_revision: fields.canonical_required("base_revision")?,
            require: parse_title_air_requirement(fields.required("require")?)?,
            values: super::title::decode_title_row(&fields.required("values")?)?,
            keep_live: fields.boolean("keep_live")?,
        },
        "crawl" => {
            let action = fields.required("action")?;
            let operation = match action.as_str() {
                "set_texts" => crate::CrawlOperation::SetTexts {
                    texts: super::scoreboard::decode_strings(&fields.required("texts")?, "texts")?,
                },
                "set_document" => crate::CrawlOperation::SetDocument {
                    document: fields.required("document")?,
                },
                _ => {
                    return Err(CodecError::InvalidField {
                        field: "action",
                        value: action,
                    });
                }
            };
            CommandPayload::Crawl { input, operation }
        }
        "scoreboard" => {
            let action = fields.required("action")?;
            let operation = match action.as_str() {
                "init" => crate::ScoreboardOperation::Init {
                    preset: super::scoreboard::parse_preset(fields.required("preset")?)?,
                    home_name: fields.required("home_name")?,
                    home_abbreviation: fields.required("home_abbreviation")?,
                    away_name: fields.required("away_name")?,
                    away_abbreviation: fields.required("away_abbreviation")?,
                },
                "action" => crate::ScoreboardOperation::Action {
                    expected_revision: fields.canonical_required("scoreboard_revision")?,
                    entries: super::scoreboard::decode_entries(&fields.required("entries")?)?,
                },
                _ => {
                    return Err(CodecError::InvalidField {
                        field: "action",
                        value: action,
                    });
                }
            };
            CommandPayload::Scoreboard { input, operation }
        }
        "title_preview" => {
            let action = fields.required("action")?;
            let operation = match action.as_str() {
                "stage" => crate::TitlePreviewOperation::Stage {
                    policy: parse_title_preview_policy(fields.required("policy")?)?,
                    values: super::title::decode_title_row(&fields.required("values")?)?,
                },
                "commit" => crate::TitlePreviewOperation::Commit {
                    base_revision: fields.canonical_required("base_revision")?,
                    require: parse_title_air_requirement(fields.required("require")?)?,
                },
                "discard" => crate::TitlePreviewOperation::Discard,
                _ => {
                    return Err(CodecError::InvalidField {
                        field: "action",
                        value: action,
                    });
                }
            };
            CommandPayload::TitlePreview { input, operation }
        }
        "title_take" => CommandPayload::TakeTitle {
            input,
            channel: decode_overlay_channel(fields)?,
            base_revision: fields.canonical_required("base_revision")?,
            fields: decode_title_fields(&fields.required("fields")?)?,
        },
        "title_field_exposure" => {
            let value = fields.required("field")?;
            let field = parse_canonical_u128(&value)
                .and_then(NonZeroU128::new)
                .map(crate::WireTitleFieldId::new)
                .ok_or(CodecError::InvalidField {
                    field: "field",
                    value,
                })?;
            CommandPayload::SetTitleFieldExposure {
                input,
                field,
                exposed: fields.boolean("exposed")?,
            }
        }
        _ => CommandPayload::TitleOffAir { input },
    })
}

fn decode_title_animation_command(
    fields: &mut Fields,
    name: &str,
) -> Result<CommandPayload, CodecError> {
    let input = fields.canonical_input("input")?;
    let base_revision = fields.canonical_required("base_revision")?;
    Ok(match name {
        "title_animation_set" => CommandPayload::SetTitleAnimation {
            input,
            base_revision,
            clip: Box::new(decode_clip(&fields.required("clip")?)?),
        },
        "title_animation_preset" => {
            let element = {
                let value = fields.required("element")?;
                parse_canonical_u128(&value)
                    .and_then(NonZeroU128::new)
                    .map(WireTitleElementId::new)
                    .ok_or(CodecError::InvalidField {
                        field: "element",
                        value,
                    })?
            };
            let phase = decode_animation_phase(fields.required("phase")?)?;
            let preset = decode_animation_preset(fields.required("preset")?)?;
            let frames = decode_phase_frames(fields)?;
            CommandPayload::ApplyTitleAnimationPreset {
                input,
                base_revision,
                element,
                phase,
                preset,
                frames,
            }
        }
        "title_animation_user_preset" => {
            let element = {
                let value = fields.required("element")?;
                parse_canonical_u128(&value)
                    .and_then(NonZeroU128::new)
                    .map(WireTitleElementId::new)
                    .ok_or(CodecError::InvalidField {
                        field: "element",
                        value,
                    })?
            };
            CommandPayload::ApplyTitleAnimationUserPreset {
                input,
                base_revision,
                element,
                phase: decode_animation_phase(fields.required("phase")?)?,
                preset: parse_grade_id("preset_id", &fields.required("preset_id")?)?,
                frames: decode_phase_frames(fields)?,
            }
        }
        "title_animation_stretch" => CommandPayload::StretchTitleAnimation {
            input,
            base_revision,
            phase: decode_animation_phase(fields.required("phase")?)?,
            frames: decode_phase_frames(fields)?,
        },
        _ => {
            return Err(CodecError::InvalidField {
                field: "payload",
                value: name.to_owned(),
            });
        }
    })
}

fn decode_scene_animation_command(
    fields: &mut Fields,
    name: &str,
) -> Result<CommandPayload, CodecError> {
    let input = fields.canonical_input("input")?;
    let base_revision = fields.canonical_required("base_revision")?;
    Ok(match name {
        "scene_animation_set" => CommandPayload::SetSceneAnimation {
            input,
            base_revision,
            clip: Box::new(decode_scene_clip(&fields.required("clip")?)?),
        },
        "scene_animation_preset" => {
            let layer = {
                let value = fields.required("layer")?;
                parse_canonical_u128(&value)
                    .and_then(|layer| u32::try_from(layer).ok())
                    .and_then(core::num::NonZeroU32::new)
                    .map(WireSceneLayerId::new)
                    .ok_or(CodecError::InvalidField {
                        field: "layer",
                        value,
                    })?
            };
            let phase = decode_animation_phase(fields.required("phase")?)?;
            let preset = decode_animation_preset(fields.required("preset")?)?;
            let frames = decode_phase_frames(fields)?;
            CommandPayload::ApplySceneAnimationPreset {
                input,
                base_revision,
                layer,
                phase,
                preset,
                frames,
            }
        }
        "scene_animation_user_preset" => {
            let layer = {
                let value = fields.required("layer")?;
                parse_canonical_u128(&value)
                    .and_then(|layer| u32::try_from(layer).ok())
                    .and_then(core::num::NonZeroU32::new)
                    .map(WireSceneLayerId::new)
                    .ok_or(CodecError::InvalidField {
                        field: "layer",
                        value,
                    })?
            };
            CommandPayload::ApplySceneAnimationUserPreset {
                input,
                base_revision,
                layer,
                phase: decode_animation_phase(fields.required("phase")?)?,
                preset: parse_grade_id("preset_id", &fields.required("preset_id")?)?,
                frames: decode_phase_frames(fields)?,
            }
        }
        "scene_animation_stretch" => CommandPayload::StretchSceneAnimation {
            input,
            base_revision,
            phase: decode_animation_phase(fields.required("phase")?)?,
            frames: decode_phase_frames(fields)?,
        },
        _ => {
            return Err(CodecError::InvalidField {
                field: "payload",
                value: name.to_owned(),
            });
        }
    })
}

/// Decodes the animation preset library commands (Protocol 2.34).
fn decode_animation_preset_command(
    fields: &mut Fields,
    name: &str,
) -> Result<CommandPayload, CodecError> {
    Ok(match name {
        "animation_preset_add" => {
            let entry = decode_animation_preset_entry(fields)?;
            CommandPayload::AddAnimationPreset {
                preset: entry.preset,
                name: entry.name,
                phase: entry.phase,
                motion: entry.motion,
                index: fields
                    .optional("index")
                    .map(decode_preset_index)
                    .transpose()?,
            }
        }
        "animation_preset_rename" => CommandPayload::RenameAnimationPreset {
            preset: parse_grade_id("preset_id", &fields.required("preset_id")?)?,
            name: decode_preset_name(fields)?,
        },
        "animation_preset_remove" => CommandPayload::RemoveAnimationPreset {
            preset: parse_grade_id("preset_id", &fields.required("preset_id")?)?,
        },
        _ => {
            return Err(CodecError::InvalidField {
                field: "payload",
                value: name.to_owned(),
            });
        }
    })
}

fn decode_preset_name(fields: &mut Fields) -> Result<String, CodecError> {
    let name = fields.required("name")?;
    validate_preset_name(&name)?;
    Ok(name)
}

fn decode_preset_index(value: String) -> Result<u16, CodecError> {
    parse_canonical_u64(&value)
        .and_then(|index| u16::try_from(index).ok())
        .filter(|index| *index < MAX_ANIMATION_PRESETS)
        .ok_or(CodecError::InvalidField {
            field: "index",
            value,
        })
}

/// Decodes `preset_id`, `name`, `phase`, and `motion`.
fn decode_animation_preset_entry(fields: &mut Fields) -> Result<AnimationPresetEntry, CodecError> {
    Ok(AnimationPresetEntry {
        preset: parse_grade_id("preset_id", &fields.required("preset_id")?)?,
        name: decode_preset_name(fields)?,
        phase: decode_animation_phase(fields.required("phase")?)?,
        motion: Box::new(decode_motion(&fields.required("motion")?)?),
    })
}

fn decode_animation_preset_state(
    fields: &mut Fields,
) -> Result<AnimationPresetStateMessage, CodecError> {
    Ok(AnimationPresetStateMessage {
        revision: fields.canonical_required("revision")?,
        entry: decode_animation_preset_entry(fields)?,
    })
}

fn decode_animation_preset_change(
    fields: &mut Fields,
) -> Result<AnimationPresetChange, CodecError> {
    let change = fields.required("change")?;
    Ok(match change.as_str() {
        "set" => AnimationPresetChange::Set {
            index: decode_preset_index(fields.required("index")?)?,
            entry: decode_animation_preset_entry(fields)?,
        },
        "removed" => AnimationPresetChange::Removed {
            preset: parse_grade_id("preset_id", &fields.required("preset_id")?)?,
        },
        _ => {
            return Err(CodecError::InvalidField {
                field: "change",
                value: change,
            });
        }
    })
}

fn decode_scene_animation_state(
    fields: &mut Fields,
) -> Result<SceneAnimationStateMessage, CodecError> {
    Ok(SceneAnimationStateMessage {
        revision: fields.canonical_required("revision")?,
        input: fields.canonical_input("input")?,
        scene: fields.canonical_scene("scene")?,
        animation_revision: fields.canonical_required("animation_revision")?,
        clip: Box::new(decode_scene_clip(&fields.required("clip")?)?),
    })
}

fn flatten_mode(fields: &mut Fields) -> Result<crate::SceneFlattenMode, CodecError> {
    let value = fields.required("flatten")?;
    crate::SceneFlattenMode::from_token(&value).ok_or(CodecError::InvalidField {
        field: "flatten",
        value,
    })
}

fn decode_scene_layout_state(fields: &mut Fields) -> Result<SceneLayoutStateMessage, CodecError> {
    let revision = fields.canonical_required("revision")?;
    let scene = fields.canonical_scene("scene")?;
    let name = fields.required("name")?;
    if name.len() > crate::MAX_SCENE_NAME_BYTES || name.chars().any(char::is_control) {
        return Err(CodecError::InvalidField {
            field: "name",
            value: format!("{} bytes", name.len()),
        });
    }
    let side = |fields: &mut Fields, name: &'static str| {
        let value = fields.canonical_required(name)?;
        u32::try_from(value).map_err(|_| CodecError::InvalidField {
            field: name,
            value: value.to_string(),
        })
    };
    let width = side(fields, "width")?;
    let height = side(fields, "height")?;
    let flatten = flatten_mode(fields)?;
    let mut layout = decode_scene_layout(width, height, &fields.required("layers")?)?;
    layout.flatten = flatten;
    Ok(SceneLayoutStateMessage {
        revision,
        scene,
        name,
        layout: Box::new(layout),
    })
}

fn decode_phase_frames(fields: &mut Fields) -> Result<u32, CodecError> {
    let value = fields.required("frames")?;
    let frames = parse_canonical_u64(&value)
        .and_then(|frames| u32::try_from(frames).ok())
        .ok_or(CodecError::InvalidField {
            field: "frames",
            value,
        })?;
    validate_phase_frames(frames)?;
    Ok(frames)
}

/// Parses a canonical decimal `u128` (no sign, no leading zero).
fn parse_canonical_u128(value: &str) -> Option<u128> {
    if value.is_empty()
        || !value.bytes().all(|byte| byte.is_ascii_digit())
        || (value.starts_with('0') && value != "0")
    {
        return None;
    }
    value.parse().ok()
}

fn decode_title_animation_state(
    fields: &mut Fields,
) -> Result<TitleAnimationStateMessage, CodecError> {
    Ok(TitleAnimationStateMessage {
        revision: fields.canonical_required("revision")?,
        input: fields.canonical_input("input")?,
        animation_revision: fields.canonical_required("animation_revision")?,
        clip: Box::new(decode_clip(&fields.required("clip")?)?),
    })
}

fn decode_title_layout_state(fields: &mut Fields) -> Result<TitleLayoutStateMessage, CodecError> {
    let revision = fields.canonical_required("revision")?;
    let input = fields.canonical_input("input")?;
    let side = |fields: &mut Fields, name: &'static str| {
        let value = fields.canonical_required(name)?;
        u32::try_from(value).map_err(|_| CodecError::InvalidField {
            field: name,
            value: value.to_string(),
        })
    };
    let width = side(fields, "width")?;
    let height = side(fields, "height")?;
    let layout = decode_layout(width, height, &fields.required("elements")?)?;
    Ok(TitleLayoutStateMessage {
        revision,
        input,
        layout: Box::new(layout),
    })
}

/// The fields every exact preview request carries, before its clip.
struct PreviewHead {
    protocol: crate::ProtocolVersion,
    request_id: String,
    input: WireInputId,
    sample: crate::TitlePreviewSample,
    width: u16,
    height: u16,
}

fn decode_preview_head(fields: &mut Fields) -> Result<PreviewHead, CodecError> {
    let protocol = fields.required("protocol")?;
    let request_id = fields.required("request_id")?;
    validate_request_id(&request_id)?;
    let input = fields.canonical_input("input")?;
    let phase = fields.required("phase")?;
    let frame = fields.canonical_required("frame")?;
    let sample = decode_preview_sample(phase, frame)?;
    let width = decode_preview_dimension(fields, "width")?;
    let height = decode_preview_dimension(fields, "height")?;
    validate_preview_size(width, height)?;
    Ok(PreviewHead {
        protocol: parse_version(&protocol).ok_or(CodecError::InvalidField {
            field: "protocol",
            value: protocol,
        })?,
        request_id,
        input,
        sample,
        width,
        height,
    })
}

fn decode_replay_preview_request(
    fields: &mut Fields,
) -> Result<crate::ReplayPreviewRequest, CodecError> {
    let protocol = fields.required("protocol")?;
    let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
        field: "protocol",
        value: protocol,
    })?;
    let request_id = fields.required("request_id")?;
    validate_request_id(&request_id)?;
    let input = fields.canonical_input("input")?;
    let width = decode_preview_dimension(fields, "width")?;
    let height = decode_preview_dimension(fields, "height")?;
    validate_preview_size(width, height)?;
    Ok(crate::ReplayPreviewRequest {
        protocol,
        request_id,
        input,
        width,
        height,
    })
}

fn decode_title_preview_request(fields: &mut Fields) -> Result<TitlePreviewRequest, CodecError> {
    let head = decode_preview_head(fields)?;
    let clip = fields
        .optional("clip")
        .map(|clip| decode_clip(&clip).map(Box::new))
        .transpose()?;
    // Drafts (Protocol 2.90) are absent rather than empty.
    let draft = match fields.optional("fields") {
        None => Vec::new(),
        Some(value) if value.is_empty() => {
            return Err(CodecError::InvalidField {
                field: "fields",
                value,
            });
        }
        Some(value) => decode_title_fields(&value)?,
    };
    Ok(TitlePreviewRequest {
        protocol: head.protocol,
        request_id: head.request_id,
        input: head.input,
        sample: head.sample,
        width: head.width,
        height: head.height,
        clip,
        fields: draft,
    })
}

fn decode_scene_preview_request(fields: &mut Fields) -> Result<ScenePreviewRequest, CodecError> {
    let head = decode_preview_head(fields)?;
    let clip = fields
        .optional("clip")
        .map(|clip| decode_scene_clip(&clip).map(Box::new))
        .transpose()?;
    Ok(ScenePreviewRequest {
        protocol: head.protocol,
        request_id: head.request_id,
        input: head.input,
        sample: head.sample,
        width: head.width,
        height: head.height,
        clip,
    })
}

fn decode_preview_dimension(fields: &mut Fields, name: &'static str) -> Result<u16, CodecError> {
    let value = fields.required(name)?;
    parse_canonical_u64(&value)
        .and_then(|dimension| u16::try_from(dimension).ok())
        .ok_or(CodecError::InvalidField { field: name, value })
}

fn decode_multiview_frame(fields: &mut Fields) -> Result<crate::MultiviewFrameMessage, CodecError> {
    let server = decode_server_identity(fields)?;
    let request_id = fields.required("request_id")?;
    validate_request_id(&request_id)?;
    let slot = super::multiview::parse_slot(&fields.required("slot")?)?;
    let view = super::multiview::parse_view(&fields.required("view")?)?;
    let frame = fields.canonical_required("frame")?;
    let width = decode_preview_dimension(fields, "width")?;
    let height = decode_preview_dimension(fields, "height")?;
    let part = decode_preview_dimension(fields, "part")?;
    let parts = decode_preview_dimension(fields, "parts")?;
    let data_value = fields.required("data")?;
    let encoded_limit = (crate::MAX_TITLE_PREVIEW_PART_BYTES * 4).div_ceil(3);
    let data = if data_value.len() > encoded_limit {
        None
    } else {
        crate::monitor_image::base64url_decode(&data_value)
    }
    .ok_or_else(|| CodecError::InvalidField {
        field: "data",
        value: format!("{} characters", data_value.len()),
    })?;
    validate_preview_part(width, height, part, parts, data.len())?;
    Ok(crate::MultiviewFrameMessage {
        server,
        request_id,
        slot,
        view,
        frame,
        width,
        height,
        part,
        parts,
        data,
    })
}

fn decode_title_preview_frame(fields: &mut Fields) -> Result<TitlePreviewFrameMessage, CodecError> {
    let server = decode_server_identity(fields)?;
    let request_id = fields.required("request_id")?;
    validate_request_id(&request_id)?;
    let input = fields.canonical_input("input")?;
    let animation_revision = fields.canonical_required("animation_revision")?;
    let draft = fields.boolean("draft")?;
    let width = decode_preview_dimension(fields, "width")?;
    let height = decode_preview_dimension(fields, "height")?;
    let part = decode_preview_dimension(fields, "part")?;
    let parts = decode_preview_dimension(fields, "parts")?;
    let data_value = fields.required("data")?;
    let encoded_limit = (crate::MAX_TITLE_PREVIEW_PART_BYTES * 4).div_ceil(3);
    let data = if data_value.len() > encoded_limit {
        None
    } else {
        crate::monitor_image::base64url_decode(&data_value)
    }
    .ok_or_else(|| CodecError::InvalidField {
        field: "data",
        value: format!("{} characters", data_value.len()),
    })?;
    validate_preview_part(width, height, part, parts, data.len())?;
    Ok(TitlePreviewFrameMessage {
        server,
        request_id,
        input,
        animation_revision,
        draft,
        width,
        height,
        part,
        parts,
        data,
    })
}

fn decode_title_state(fields: &mut Fields) -> Result<TitleStateMessage, CodecError> {
    let name = fields.required("name")?;
    validate_title_name(&name)?;
    let field_revision = fields.canonical_required("field_revision")?;
    let statuses = decode_title_field_statuses(fields, field_revision)?;
    let phase = decode_title_phase(&fields.required("phase")?)?;
    let phase_frame = fields.canonical_required("phase_frame")?;
    let phase_frames = fields.canonical_required("phase_frames")?;
    validate_title_phase(phase, phase_frame, phase_frames)?;
    let shown = fields.required("shown")?;
    let since_frame = fields.canonical_required("since_frame")?;
    let timeline = decode_title_timeline(&shown, since_frame)?;
    Ok(TitleStateMessage {
        revision: fields.canonical_required("revision")?,
        input: fields.canonical_input("input")?,
        name,
        field_revision,
        phase,
        phase_frame,
        phase_frames,
        timeline,
        fields: statuses,
    })
}

/// A title's complete field state from its `fields`, `field_names`,
/// `field_exposed` (Protocol 2.90), and `field_revisions` (Protocol 2.96)
/// values; no field revision may exceed the title's `field_revision`.
fn decode_title_field_statuses(
    fields: &mut Fields,
    field_revision: u64,
) -> Result<Vec<TitleFieldStatus>, CodecError> {
    let values = decode_title_fields(&fields.required("fields")?)?;
    let names = decode_title_field_names(&fields.required("field_names")?, values.len())?;
    let exposed = decode_title_field_exposure(&fields.required("field_exposed")?, values.len())?;
    let revisions = decode_title_field_revisions(
        &fields.required("field_revisions")?,
        values.len(),
        field_revision,
    )?;
    Ok(values
        .into_iter()
        .zip(names)
        .zip(exposed)
        .zip(revisions)
        .map(|(((update, name), exposed), revision)| TitleFieldStatus {
            field: update.field,
            name,
            value: update.value,
            exposed,
            revision,
        })
        .collect())
}

fn decode_new_input_name(fields: &mut Fields) -> Result<String, CodecError> {
    let name = fields.required("name")?;
    validate_new_input_name(&name)?;
    Ok(name)
}

fn parse_safe_area_guides(
    fields: &mut dyn FieldSource,
    name: &'static str,
) -> Result<crate::WireSafeAreaGuides, CodecError> {
    let value = fields.required(name)?;
    crate::WireSafeAreaGuides::from_tokens(&value)
        .ok_or(CodecError::InvalidField { field: name, value })
}

fn parse_scope_monitor(
    fields: &mut dyn FieldSource,
    name: &'static str,
) -> Result<crate::WireScopeMonitorSettings, CodecError> {
    let value = fields.required(name)?;
    crate::WireScopeMonitorSettings::from_tokens(&value)
        .ok_or(CodecError::InvalidField { field: name, value })
}

#[allow(clippy::too_many_lines)] // one arm per input source
fn decode_live_input_source(fields: &mut Fields) -> Result<LiveInputSource, CodecError> {
    let kind = fields.required("kind")?;
    match kind.as_str() {
        "solid" => {
            let value = fields.required("color")?;
            let [red, green, blue, alpha] =
                decode_rgba(&value).ok_or(CodecError::InvalidField {
                    field: "color",
                    value,
                })?;
            Ok(LiveInputSource::Solid {
                red,
                green,
                blue,
                alpha,
            })
        }
        "bars" => Ok(LiveInputSource::Bars),
        "network_stream" => Ok(LiveInputSource::NetworkStream(Box::new(
            super::network_stream::decode_config(fields, super::network_stream::Secrets::Exact)?,
        ))),
        "capture" => Ok(LiveInputSource::Capture(Box::new(
            super::capture::decode_config(fields)?,
        ))),
        "system_audio" => Ok(LiveInputSource::SystemAudio(Box::new(
            super::system_audio::decode_config(fields)?,
        ))),
        "image" | "slideshow" => match super::still::decode_source(&kind, fields)? {
            Some(crate::WireStillSource::Image(config)) => {
                Ok(LiveInputSource::Image(Box::new(config)))
            }
            Some(crate::WireStillSource::Slideshow(config)) => {
                Ok(LiveInputSource::Slideshow(Box::new(config)))
            }
            None => Err(CodecError::InvalidField {
                field: "kind",
                value: kind,
            }),
        },
        "screen_capture" => Ok(LiveInputSource::ScreenCapture(Box::new(
            super::screen_capture::decode_config(fields)?,
        ))),
        "replay" => Ok(LiveInputSource::Replay),
        "program_feed" => Ok(LiveInputSource::ProgramFeed),
        "preview_feed" => Ok(LiveInputSource::PreviewFeed),
        "alias" => {
            let target = fields.canonical_input("target")?;
            let crop_x = fields.optional("crop_x");
            let crop_y = fields.optional("crop_y");
            let crop_width = fields.optional("crop_width");
            let crop_height = fields.optional("crop_height");
            let crop = match (crop_x, crop_y, crop_width, crop_height) {
                (None, None, None, None) => None,
                (Some(x), Some(y), Some(width), Some(height)) => {
                    let x = crop_dimension("crop_x", x)?;
                    let y = crop_dimension("crop_y", y)?;
                    let width = crop_dimension("crop_width", width)?;
                    let height = crop_dimension("crop_height", height)?;
                    let crop = crate::WireLayerCrop {
                        x,
                        y,
                        width,
                        height,
                    };
                    if !crop.fits_source() {
                        return Err(CodecError::InvalidField {
                            field: "crop_width",
                            value: format!("{width}x{height}"),
                        });
                    }
                    Some(crop)
                }
                _ => {
                    return Err(CodecError::InvalidField {
                        field: "crop_x",
                        value: "incomplete crop".to_owned(),
                    });
                }
            };
            let effects = fields
                .optional("effects")
                .map(|value| super::scene_layout::decode_effect_list(&value))
                .transpose()?
                .unwrap_or_default();
            let opacity = fields.optional("opacity").map_or(Ok(u8::MAX), |value| {
                value.parse::<u8>().map_err(|_| CodecError::InvalidField {
                    field: "opacity",
                    value: value.clone(),
                })
            })?;
            let mask = match (
                fields.optional("mask_x"),
                fields.optional("mask_y"),
                fields.optional("mask_width"),
                fields.optional("mask_height"),
            ) {
                (None, None, None, None) => None,
                (Some(x), Some(y), Some(width), Some(height)) => Some(crate::WireLayerMask {
                    x: crop_dimension("mask_x", x)?,
                    y: crop_dimension("mask_y", y)?,
                    width: crop_dimension("mask_width", width)?,
                    height: crop_dimension("mask_height", height)?,
                    invert: fields
                        .optional("mask_invert")
                        .is_some_and(|value| value == "1"),
                }),
                _ => {
                    return Err(CodecError::InvalidField {
                        field: "mask_x",
                        value: "incomplete mask".to_owned(),
                    });
                }
            };
            Ok(LiveInputSource::Alias {
                target,
                crop,
                effects,
                opacity,
                mask,
            })
        }
        _ => Err(CodecError::InvalidField {
            field: "kind",
            value: kind,
        }),
    }
}

fn crop_dimension(field: &'static str, value: String) -> Result<u32, CodecError> {
    value
        .parse::<u32>()
        .map_err(|_| CodecError::InvalidField { field, value })
}

fn decode_edit_command(fields: &mut Fields, name: &str) -> Result<CommandPayload, CodecError> {
    Ok(match name {
        "undo" => CommandPayload::Undo {
            expected_edit: decode_expected_edit(fields)?,
        },
        "redo" => CommandPayload::Redo {
            expected_edit: decode_expected_edit(fields)?,
        },
        "edit_lock" => CommandPayload::SetEditLock {
            scope: decode_edit_lock_scope(fields)?,
            locked: fields.boolean("locked")?,
        },
        _ => unreachable!("only edit-history and padlock command names are delegated"),
    })
}

fn decode_expected_edit(fields: &mut Fields) -> Result<Option<u64>, CodecError> {
    match fields.canonical_optional("expected_edit")? {
        Some(0) => Err(CodecError::InvalidField {
            field: "expected_edit",
            value: "0".to_owned(),
        }),
        expected => Ok(expected),
    }
}

fn decode_edit_lock_scope(fields: &mut Fields) -> Result<EditLockScope, CodecError> {
    let scope = fields.required("scope")?;
    match scope.as_str() {
        "project" => Ok(EditLockScope::Project),
        "input" => {
            let value = fields.required("input")?;
            parse_canonical_input(&value)
                .map(EditLockScope::Input)
                .ok_or(CodecError::InvalidField {
                    field: "input",
                    value,
                })
        }
        _ => Err(CodecError::InvalidField {
            field: "scope",
            value: scope,
        }),
    }
}

fn decode_edit_history(
    fields: &mut Fields,
    revision: u64,
) -> Result<EditHistoryStatus, CodecError> {
    let depth = |fields: &mut Fields, name: &'static str| -> Result<u16, CodecError> {
        let value = fields.canonical_required(name)?;
        u16::try_from(value).map_err(|_| CodecError::InvalidField {
            field: name,
            value: value.to_string(),
        })
    };
    let history = EditHistoryStatus {
        undo_depth: depth(fields, "undo_depth")?,
        next_undo: fields.canonical_optional("undo_edit")?,
        redo_depth: depth(fields, "redo_depth")?,
        next_redo: fields.canonical_optional("redo_edit")?,
    };
    validate_edit_history(&history, revision)?;
    Ok(history)
}

fn decode_edit_locks(
    fields: &mut Fields,
    inputs: &[crate::InputStatus],
) -> Result<EditLockStatus, CodecError> {
    let project = fields.boolean("project_locked")?;
    let value = fields.required("locked_inputs")?;
    let locked = if value.is_empty() {
        Vec::new()
    } else {
        if value.split(',').take(MAX_LIST_ITEMS + 1).count() > MAX_LIST_ITEMS {
            return Err(CodecError::TooManyItems("locked_inputs"));
        }
        value
            .split(',')
            .map(parse_canonical_input)
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| CodecError::InvalidField {
                field: "locked_inputs",
                value: value.clone(),
            })?
    };
    let inputs = inputs.iter().map(|status| status.input).collect::<Vec<_>>();
    validate_locked_inputs(&locked, &inputs)?;
    Ok(EditLockStatus {
        project,
        inputs: locked,
    })
}

fn decode_frozen_inputs(value: &str) -> Result<Vec<crate::WireInputId>, CodecError> {
    if value.is_empty() {
        return Ok(Vec::new());
    }
    let inputs = super::value::parse_input_ids(value)?;
    if inputs.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(CodecError::InvalidField {
            field: "frozen_inputs",
            value: value.to_owned(),
        });
    }
    Ok(inputs)
}

fn decode_overlay_command(fields: &mut Fields, name: &str) -> Result<CommandPayload, CodecError> {
    let channel = decode_overlay_channel(fields)?;
    Ok(match name {
        "overlay_take" => CommandPayload::TakeOverlay {
            channel,
            source: fields.input("source")?,
        },
        "overlay_update" => CommandPayload::UpdateOverlay {
            channel,
            source: fields.input("source")?,
        },
        "overlay_off" => CommandPayload::OverlayOff { channel },
        "overlay_output" => CommandPayload::SetOverlayOutputInclusion {
            channel,
            output: decode_output(fields, "output")?,
            included: fields.boolean("included")?,
        },
        "overlay_transition" => {
            let transition =
                decode_overlay_transition(fields.required("transition")?, "transition")?;
            let duration_frames = fields.parse_required("duration_frames")?;
            validate_overlay_duration(duration_frames, "duration_frames")?;
            CommandPayload::ConfigureOverlayTransition {
                channel,
                transition,
                duration_frames,
            }
        }
        "overlay_appearance" => CommandPayload::ConfigureOverlayAppearance {
            channel,
            position: decode_overlay_position(fields.required("position")?, "position")?,
            border: decode_overlay_border(fields.required("border")?, "border")?,
        },
        "overlay_queue" => CommandPayload::QueueOverlay {
            channel,
            source: fields.input("source")?,
        },
        "overlay_next" => CommandPayload::TakeNextOverlay { channel },
        _ => unreachable!("only overlay command names are delegated"),
    })
}

fn decode_overlay_channel(fields: &mut Fields) -> Result<WireOverlayChannelId, CodecError> {
    let number: u8 = fields.parse_required("channel")?;
    WireOverlayChannelId::new(number).ok_or(CodecError::InvalidField {
        field: "channel",
        value: number.to_string(),
    })
}

fn decode_overlay_transition(
    value: String,
    field: &'static str,
) -> Result<crate::OverlayTransitionKind, CodecError> {
    crate::OverlayTransitionKind::from_token(&value)
        .ok_or(CodecError::InvalidField { field, value })
}

fn decode_overlay_position(
    value: String,
    field: &'static str,
) -> Result<crate::OverlayPositionPreset, CodecError> {
    match value.as_str() {
        "full_frame" => Ok(crate::OverlayPositionPreset::FullFrame),
        "top_left" => Ok(crate::OverlayPositionPreset::TopLeft),
        "top_right" => Ok(crate::OverlayPositionPreset::TopRight),
        "bottom_left" => Ok(crate::OverlayPositionPreset::BottomLeft),
        "bottom_right" => Ok(crate::OverlayPositionPreset::BottomRight),
        _ => Err(CodecError::InvalidField { field, value }),
    }
}

fn decode_overlay_border(
    value: String,
    field: &'static str,
) -> Result<crate::OverlayBorderPreset, CodecError> {
    match value.as_str() {
        "none" => Ok(crate::OverlayBorderPreset::None),
        "thin_white" => Ok(crate::OverlayBorderPreset::ThinWhite),
        "thick_white" => Ok(crate::OverlayBorderPreset::ThickWhite),
        _ => Err(CodecError::InvalidField { field, value }),
    }
}

fn decode_output(fields: &mut Fields, field: &'static str) -> Result<WireOutputId, CodecError> {
    let value = fields.required(field)?;
    let id = NonZeroU128::new(value.parse().map_err(|_| CodecError::InvalidField {
        field,
        value: value.clone(),
    })?)
    .ok_or(CodecError::InvalidField { field, value })?;
    Ok(WireOutputId::new(id))
}

fn decode_stream_target(fields: &mut Fields) -> Result<WireStreamTargetId, CodecError> {
    let value = fields.required("target")?;
    let id = NonZeroU128::new(value.parse().map_err(|_| CodecError::InvalidField {
        field: "target",
        value: value.clone(),
    })?)
    .ok_or(CodecError::InvalidField {
        field: "target",
        value,
    })?;
    Ok(WireStreamTargetId::new(id))
}

fn decode_configure_stinger(fields: &mut Fields) -> Result<CommandPayload, CodecError> {
    let audio_policy = fields.required("audio_policy")?;
    let missing_media_fallback = fields.required("missing_media_fallback")?;
    Ok(CommandPayload::ConfigureStinger {
        slot: decode_stinger_slot(fields)?,
        media_input: fields.input("media_input")?,
        preload: fields.boolean("preload")?,
        cut_point_frames: fields.parse_required("cut_point_frames")?,
        audio_policy: match audio_policy.as_str() {
            "muted" => StingerAudioPolicy::Muted,
            "stinger_only" => StingerAudioPolicy::StingerOnly,
            "mix_with_program" => StingerAudioPolicy::MixWithProgram,
            _ => {
                return Err(CodecError::InvalidField {
                    field: "audio_policy",
                    value: audio_policy,
                });
            }
        },
        missing_media_fallback: match missing_media_fallback.as_str() {
            "cut" => StingerMissingMediaFallback::Cut,
            "fade" => StingerMissingMediaFallback::Fade,
            "keep_program" => StingerMissingMediaFallback::KeepProgram,
            _ => {
                return Err(CodecError::InvalidField {
                    field: "missing_media_fallback",
                    value: missing_media_fallback,
                });
            }
        },
    })
}

fn decode_stinger_slot(fields: &mut Fields) -> Result<WireStingerSlotId, CodecError> {
    let number: u8 = fields.parse_required("slot")?;
    WireStingerSlotId::new(number).ok_or(CodecError::InvalidField {
        field: "slot",
        value: number.to_string(),
    })
}

fn decode_stream_command(fields: &mut Fields, name: &str) -> Result<CommandPayload, CodecError> {
    let target = decode_stream_target(fields)?;
    Ok(match name {
        "stream_start" => CommandPayload::StreamStart { target },
        "stream_stop" => CommandPayload::StreamStop { target },
        _ => unreachable!("only stream command names are delegated"),
    })
}

fn decode_record_command(fields: &mut Fields, name: &str) -> Result<CommandPayload, CodecError> {
    let recorder = decode_recorder_slot(fields)?;
    Ok(match name {
        "record_start" => CommandPayload::RecordStart { recorder },
        "record_stop" => CommandPayload::RecordStop { recorder },
        _ => unreachable!("only record command names are delegated"),
    })
}

fn decode_recorder_slot(fields: &mut Fields) -> Result<WireRecorderSlot, CodecError> {
    let number: u8 = fields.parse_required("recorder")?;
    WireRecorderSlot::new(number).ok_or(CodecError::InvalidField {
        field: "recorder",
        value: number.to_string(),
    })
}

fn decode_result(fields: &mut Fields) -> Result<CommandResult, CodecError> {
    let status = fields.required("status")?;
    match status.as_str() {
        "accepted" => Ok(CommandResult::Accepted {
            id: fields.required("id")?,
            revision: fields.parse_required("revision")?,
            scheduled_frame: fields.parse_optional("scheduled_frame")?,
        }),
        "rejected" => Ok(CommandResult::Rejected {
            id: fields.required("id")?,
            code: fields.required("code")?,
            message: fields.required("message")?,
            fields: parse_field_issues(&fields.required("fields")?)?,
            current_revision: fields.parse_required("current_revision")?,
            retryable: fields.boolean("retryable")?,
            reason: fields
                .optional("reason")
                .map(|reason| super::decode_refusal_reason(&reason))
                .transpose()?,
        }),
        _ => Err(CodecError::InvalidField {
            field: "status",
            value: status,
        }),
    }
}

#[allow(clippy::too_many_lines)] // one field per snapshot member
fn decode_snapshot(fields: &mut Fields) -> Result<SnapshotMessage, CodecError> {
    let inputs = parse_input_statuses(&fields.required("inputs")?)?;
    let revision = fields.parse_required("revision")?;
    let edit_locks = decode_edit_locks(fields, &inputs)?;
    let frozen_inputs = decode_frozen_inputs(&fields.required("frozen_inputs")?)?;
    super::value::validate_frozen_inputs(&frozen_inputs, &inputs)?;
    let edit_history = decode_edit_history(fields, revision)?;
    let titles = decode_title_summaries(
        &fields.required("titles")?,
        &inputs.iter().map(|input| input.input).collect::<Vec<_>>(),
    )?;
    let scenes = decode_scene_list(
        &fields.required("scenes")?,
        &inputs.iter().map(|input| input.input).collect::<Vec<_>>(),
    )?;
    let layout_scenes = decode_layout_scenes(&fields.required("layout_scenes")?)?;
    let frame_rate = decode_frame_rate(fields.required("frame_rate")?)?;
    let playlist_follows = fields.boolean("playlist")?;
    let grade_states = {
        let value = fields.required("grade_states")?;
        parse_canonical_u64(&value)
            .and_then(|count| u16::try_from(count).ok())
            .filter(|count| *count <= MAX_GRADE_STATES)
            .ok_or(CodecError::InvalidField {
                field: "grade_states",
                value,
            })?
    };
    let animation_preset_states = {
        let value = fields.required("animation_preset_states")?;
        parse_canonical_u64(&value)
            .and_then(|count| u16::try_from(count).ok())
            .filter(|count| *count <= MAX_ANIMATION_PRESETS)
            .ok_or(CodecError::InvalidField {
                field: "animation_preset_states",
                value,
            })?
    };
    Ok(SnapshotMessage {
        engine: decode_identity(fields)?,
        revision,
        show_name: fields.required("show_name")?,
        production_clocks: crate::production_clock::decode_names(
            &fields.required("production_clocks")?,
        )?,
        inputs,
        outputs: parse_output_statuses(&fields.required("outputs")?)?,
        input_audio_strips: decode_input_audio_strips(fields)?,
        desired_program: fields.input("desired_program")?,
        desired_preview: fields.input("desired_preview")?,
        realized_program: fields.input("realized_program")?,
        realized_preview: fields.input("realized_preview")?,
        desired_manual_transition: decode_manual_status(fields, ManualStatusFields::Desired)?,
        realized_manual_transition: decode_manual_status(fields, ManualStatusFields::Realized)?,
        desired_fade_to_black: decode_fade_to_black_state(fields, FadeToBlackStateFields::Desired)?,
        realized_fade_to_black: decode_fade_to_black_state(
            fields,
            FadeToBlackStateFields::Realized,
        )?,
        stingers: decode_stingers(fields)?,
        streams: parse_stream_statuses(&fields.required("streams")?)?,
        recordings: parse_recording_statuses(&fields.required("recordings")?)?,
        desired_overlays: decode_overlays(fields, "desired_overlays")?,
        realized_overlays: decode_overlays(fields, "realized_overlays")?,
        edit_locks,
        edit_history,
        frozen_inputs,
        titles,
        scenes,
        layout_scenes,
        frame_rate,
        playlist_follows,
        grade_states,
        animation_preset_states,
        transition_favorites: decode_favorites(&fields.required("transition_favorites")?)?,
        media_states: {
            let value = fields.required("media_states")?;
            parse_canonical_u64(&value)
                .and_then(|count| u16::try_from(count).ok())
                .filter(|count| *count <= MAX_MEDIA_STATES)
                .ok_or(CodecError::InvalidField {
                    field: "media_states",
                    value,
                })?
        },
        paged_states: {
            let value = fields.required("paged_states")?;
            parse_canonical_u64(&value)
                .and_then(|count| u16::try_from(count).ok())
                .filter(|count| *count <= crate::MAX_PAGED_STATES)
                .ok_or(CodecError::InvalidField {
                    field: "paged_states",
                    value,
                })?
        },
        cue_list_states: super::cue::parse_list_count(&fields.required("cue_list_states")?)?,
        script_states: super::script::parse_state_count(&fields.required("script_states")?)?,
        shortcut_states: super::shortcut::parse_state_count(&fields.required("shortcut_states")?)?,
        still_states: {
            let value = fields.required("still_states")?;
            parse_canonical_u64(&value)
                .and_then(|count| u16::try_from(count).ok())
                .filter(|count| *count <= crate::MAX_STILL_STATES)
                .ok_or(CodecError::InvalidField {
                    field: "still_states",
                    value,
                })?
        },
        media_list_states: super::media_list::parse_state_count(
            &fields.required("media_list_states")?,
        )?,
        input_categories: super::input_lifecycle::decode_categories(
            &fields.required("input_categories")?,
        )?,
        audio_mixer: super::audio_mixer::decode_status(fields)?,
        fade_to_black_excluded_outputs: super::audio_mixer::decode_excluded_outputs(
            &fields.required("fade_to_black_excluded_outputs")?,
        )?,
        fade_to_black_output_durations: super::audio_mixer::decode_snapshot_output_durations(
            fields,
        )?,
        fade_to_black_curve: super::audio_mixer::decode_snapshot_curve(fields)?,
        safe_area_guides: parse_safe_area_guides(fields, "safe_area_guides")?,
        scope_monitor: parse_scope_monitor(fields, "scope_monitor")?,
        logical_outputs: super::logical_output::decode_entries(
            &fields.required("logical_outputs")?,
        )?,
        secondary_mixes: super::secondary_mix::decode_entries(
            &fields.required("secondary_mixes")?,
        )?,
        secondary_mix_states: super::secondary_mix::decode_states(
            &fields.required("secondary_mix_states")?,
        )?,
        input_video_delays: super::video_delay::decode_entries(
            &fields.required("input_video_delays")?,
        )?,
        display_outputs: super::display_output::decode_entries(
            &fields.required("display_outputs")?,
        )?,
        display_output_states: super::display_output::decode_states(
            &fields.required("display_output_states")?,
        )?,
        network_streams: super::network_stream::decode_entries(
            &fields.required("network_streams")?,
        )?,
        capture_inputs: super::capture::decode_entries(&fields.required("capture_inputs")?)?,
        system_audio_inputs: super::system_audio::decode_entries(
            &fields.required("system_audio_inputs")?,
        )?,
        screen_capture_inputs: super::screen_capture::decode_entries(
            &fields.required("screen_capture_inputs")?,
        )?,
        stream_targets: super::stream_target::decode_entries(&fields.required("stream_targets")?)?,
        live_lan: super::live_lan::decode_entry(&fields.required("live_lan")?)?,
        live_lan_status: super::live_lan::decode_snapshot_status(
            &fields.required("live_lan_status")?,
        )?,
        alert_rules: super::alert_rules::decode_settings(&fields.required("alert_rules")?)?,
        transitions_in_flight: decode_transitions_in_flight(
            &fields.required("transitions_in_flight")?,
            revision,
        )?,
    })
}

/// Decodes a snapshot's in-flight timed Program operations (Protocol
/// 2.94), the exact inverse of their encoding.
fn decode_transitions_in_flight(value: &str, revision: u64) -> Result<Vec<u64>, CodecError> {
    if value.is_empty() {
        return Ok(Vec::new());
    }
    if value.split(',').take(MAX_LIST_ITEMS + 1).count() > MAX_LIST_ITEMS {
        return Err(CodecError::TooManyItems("transitions_in_flight"));
    }
    let invalid = || CodecError::InvalidField {
        field: "transitions_in_flight",
        value: value.to_owned(),
    };
    let revisions = value
        .split(',')
        .map(|entry| {
            parse_canonical_u64(entry)
                .filter(|in_flight| (1..=revision).contains(in_flight))
                .ok_or_else(invalid)
        })
        .collect::<Result<Vec<_>, _>>()?;
    if revisions.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(invalid());
    }
    Ok(revisions)
}

/// Decodes `library=<id>` or `grade=<grade>`: exactly one of them, or, when
/// `optional`, neither.
fn decode_grade_source(
    fields: &mut Fields,
    optional: bool,
) -> Result<Option<WireGradeSource>, CodecError> {
    match (fields.optional("library"), fields.optional("grade")) {
        (Some(library), None) => Ok(Some(WireGradeSource::Library(parse_grade_id(
            "library", &library,
        )?))),
        (None, Some(grade)) => Ok(Some(WireGradeSource::Inline(decode_grade(&grade)?))),
        (None, None) if optional => Ok(None),
        (None, None) => Err(CodecError::MissingField("grade")),
        (Some(_), Some(grade)) => Err(CodecError::InvalidField {
            field: "grade",
            value: grade,
        }),
    }
}

/// Decodes the optional live drag of a grade set or clear (Protocol 2.56):
/// `gesture` (a canonical nonzero decimal) with `continues` (`true` or
/// `false`), or neither.
fn decode_grade_gesture(fields: &mut Fields) -> Result<Option<crate::GradeGesture>, CodecError> {
    let Some(token) = fields.optional("gesture") else {
        return match fields.optional("continues") {
            Some(_) => Err(CodecError::MissingField("gesture")),
            None => Ok(None),
        };
    };
    let token = parse_canonical_u64(&token)
        .and_then(core::num::NonZeroU64::new)
        .ok_or(CodecError::InvalidField {
            field: "gesture",
            value: token,
        })?;
    let continues = match fields.required("continues")?.as_str() {
        "true" => true,
        "false" => false,
        other => {
            return Err(CodecError::InvalidField {
                field: "continues",
                value: other.to_owned(),
            });
        }
    };
    Ok(Some(crate::GradeGesture { token, continues }))
}

fn decode_required_grade_source(fields: &mut Fields) -> Result<WireGradeSource, CodecError> {
    decode_grade_source(fields, false)?.ok_or(CodecError::MissingField("grade"))
}

fn decode_grade_name(fields: &mut Fields) -> Result<String, CodecError> {
    let name = fields.required("name")?;
    validate_grade_name(&name)?;
    Ok(name)
}

fn decode_list_index(value: String) -> Result<u16, CodecError> {
    parse_canonical_u64(&value)
        .and_then(|index| u16::try_from(index).ok())
        .filter(|index| usize::from(*index) < MAX_LIST_ITEMS)
        .ok_or(CodecError::InvalidField {
            field: "index",
            value,
        })
}

/// Decodes the LUT id, name, kind, and size of an imported LUT.
fn decode_lut_metadata(
    fields: &mut Fields,
) -> Result<(core::num::NonZeroU32, String, fm_grade::CubeKind, u32), CodecError> {
    let lut = parse_grade_id("lut_id", &fields.required("lut_id")?)?;
    let name = decode_grade_name(fields)?;
    let kind = decode_cube_kind(&fields.required("kind")?)?;
    let size = {
        let value = fields.required("size")?;
        parse_canonical_u64(&value)
            .and_then(|size| u32::try_from(size).ok())
            .ok_or(CodecError::InvalidField {
                field: "size",
                value,
            })?
    };
    validate_lut_size(kind, size)?;
    Ok((lut, name, kind, size))
}

/// Decodes a scene layer id (`layer`, Protocol 2.33): a canonical nonzero
/// 32-bit decimal.
fn decode_grade_layer(fields: &mut Fields) -> Result<WireSceneLayerId, CodecError> {
    parse_grade_id("layer", &fields.required("layer")?).map(WireSceneLayerId::new)
}

/// Decodes the grade commands (Protocol 2.28; layer grades 2.33).
fn decode_grade_command(fields: &mut Fields, name: &str) -> Result<CommandPayload, CodecError> {
    Ok(match name {
        "grade_input_set" => CommandPayload::SetInputGrade {
            input: fields.canonical_input("input")?,
            source: Some(decode_required_grade_source(fields)?),
            gesture: decode_grade_gesture(fields)?,
        },
        "grade_input_clear" => CommandPayload::SetInputGrade {
            input: fields.canonical_input("input")?,
            source: None,
            gesture: decode_grade_gesture(fields)?,
        },
        "grade_layer_set" => CommandPayload::SetLayerGrade {
            scene: fields.canonical_scene("scene")?,
            layer: decode_grade_layer(fields)?,
            source: Some(decode_required_grade_source(fields)?),
            gesture: decode_grade_gesture(fields)?,
        },
        "grade_layer_clear" => CommandPayload::SetLayerGrade {
            scene: fields.canonical_scene("scene")?,
            layer: decode_grade_layer(fields)?,
            source: None,
            gesture: decode_grade_gesture(fields)?,
        },
        "grade_program_set" => CommandPayload::SetProgramGrade {
            source: Some(decode_required_grade_source(fields)?),
            gesture: decode_grade_gesture(fields)?,
        },
        "grade_program_clear" => CommandPayload::SetProgramGrade {
            source: None,
            gesture: decode_grade_gesture(fields)?,
        },
        "grade_library_add" => CommandPayload::AddLibraryGrade {
            grade: parse_grade_id("grade_id", &fields.required("grade_id")?)?,
            name: decode_grade_name(fields)?,
            value: decode_grade(&fields.required("grade")?)?,
            index: fields
                .optional("index")
                .map(decode_list_index)
                .transpose()?,
        },
        "grade_library_update" => CommandPayload::UpdateLibraryGrade {
            grade: parse_grade_id("grade_id", &fields.required("grade_id")?)?,
            name: decode_grade_name(fields)?,
            value: decode_grade(&fields.required("grade")?)?,
        },
        "grade_library_remove" => CommandPayload::RemoveLibraryGrade {
            grade: parse_grade_id("grade_id", &fields.required("grade_id")?)?,
        },
        "grade_lut_import" => CommandPayload::ImportGradeLut {
            lut: parse_grade_id("lut_id", &fields.required("lut_id")?)?,
            name: decode_grade_name(fields)?,
            data: decode_lut_data(&fields.required("data")?)?,
        },
        "grade_lut_remove" => CommandPayload::RemoveGradeLut {
            lut: parse_grade_id("lut_id", &fields.required("lut_id")?)?,
        },
        _ => {
            return Err(CodecError::InvalidField {
                field: "payload",
                value: name.to_owned(),
            });
        }
    })
}

fn decode_grade_state(fields: &mut Fields) -> Result<GradeStateMessage, CodecError> {
    let revision = fields.canonical_required("revision")?;
    let entry = fields.required("entry")?;
    let entry = match entry.as_str() {
        "lut" => {
            let (lut, name, kind, size) = decode_lut_metadata(fields)?;
            GradeEntry::Lut {
                lut,
                name,
                kind,
                size,
            }
        }
        "library" => GradeEntry::Library {
            grade: parse_grade_id("grade_id", &fields.required("grade_id")?)?,
            name: decode_grade_name(fields)?,
            value: decode_grade(&fields.required("grade")?)?,
        },
        "input" => GradeEntry::Input {
            input: fields.canonical_input("input")?,
            source: decode_required_grade_source(fields)?,
        },
        "layer" => GradeEntry::Layer {
            scene: fields.canonical_scene("scene")?,
            layer: decode_grade_layer(fields)?,
            source: decode_required_grade_source(fields)?,
        },
        "program" => GradeEntry::Program {
            source: decode_required_grade_source(fields)?,
        },
        _ => {
            return Err(CodecError::InvalidField {
                field: "entry",
                value: entry,
            });
        }
    };
    Ok(GradeStateMessage { revision, entry })
}

fn decode_grade_change(fields: &mut Fields) -> Result<GradeChange, CodecError> {
    let change = fields.required("change")?;
    Ok(match change.as_str() {
        "lut_imported" => {
            let (lut, name, kind, size) = decode_lut_metadata(fields)?;
            GradeChange::LutImported {
                lut,
                name,
                kind,
                size,
            }
        }
        "lut_removed" => GradeChange::LutRemoved {
            lut: parse_grade_id("lut_id", &fields.required("lut_id")?)?,
        },
        "library" => GradeChange::Library {
            grade: parse_grade_id("grade_id", &fields.required("grade_id")?)?,
            index: decode_list_index(fields.required("index")?)?,
            name: decode_grade_name(fields)?,
            value: decode_grade(&fields.required("grade")?)?,
        },
        "library_removed" => GradeChange::LibraryRemoved {
            grade: parse_grade_id("grade_id", &fields.required("grade_id")?)?,
        },
        "input" => GradeChange::Input {
            input: fields.canonical_input("input")?,
            source: decode_grade_source(fields, true)?,
        },
        "layer" => GradeChange::Layer {
            scene: fields.canonical_scene("scene")?,
            layer: decode_grade_layer(fields)?,
            source: decode_grade_source(fields, true)?,
        },
        "program" => GradeChange::Program {
            source: decode_grade_source(fields, true)?,
        },
        _ => {
            return Err(CodecError::InvalidField {
                field: "change",
                value: change,
            });
        }
    })
}

fn decode_playlist_state_record(fields: &mut Fields) -> Result<PlaylistStateMessage, CodecError> {
    Ok(PlaylistStateMessage {
        revision: fields.canonical_required("revision")?,
        frame: fields.canonical_required("frame")?,
        loop_mode: parse_playlist_loop(fields.required("loop")?)?,
        entries: decode_playlist_entries(&fields.required("entries")?)?,
        state: decode_playlist_state(fields.required("state")?)?,
    })
}

fn decode_input_audio_strips(
    fields: &mut Fields,
) -> Result<Vec<InputAudioStripStatus>, CodecError> {
    let value = fields.required("input_audio_strips")?;
    if value.is_empty() || value.split(',').take(MAX_LIST_ITEMS + 1).count() > MAX_LIST_ITEMS {
        return Err(CodecError::InvalidField {
            field: "input_audio_strips",
            value,
        });
    }
    let mut inputs = BTreeSet::new();
    value
        .split(',')
        .map(|entry| {
            let invalid = || CodecError::InvalidField {
                field: "input_audio_strips",
                value: entry.to_owned(),
            };
            let mut parts = entry.split(':');
            let input = parts.next().ok_or_else(invalid)?;
            let gain_millidb = parts.next().ok_or_else(invalid)?;
            let balance_basis_points = parts.next().ok_or_else(invalid)?;
            let pan_basis_points = parts.next().ok_or_else(invalid)?;
            let muted = parts.next().ok_or_else(invalid)?;
            let soloed = parts.next().ok_or_else(invalid)?;
            let follow_video = parts.next().ok_or_else(invalid)?;
            let delay_samples = parts.next().ok_or_else(invalid)?;
            let group = parts.next().ok_or_else(invalid)?;
            let sends = parts.next().ok_or_else(invalid)?;
            if parts.next().is_some() {
                return Err(invalid());
            }
            let status = InputAudioStripStatus {
                input: parse_input(input).ok_or_else(invalid)?,
                gain_millidb: gain_millidb.parse().map_err(|_| invalid())?,
                balance_basis_points: balance_basis_points.parse().map_err(|_| invalid())?,
                pan_basis_points: pan_basis_points.parse().map_err(|_| invalid())?,
                group: super::audio_mixer::decode_strip_group(group).ok_or_else(invalid)?,
                muted: match muted {
                    "0" => false,
                    "1" => true,
                    _ => return Err(invalid()),
                },
                soloed: match soloed {
                    "0" => false,
                    "1" => true,
                    _ => return Err(invalid()),
                },
                follow_video: match follow_video {
                    "0" => false,
                    "1" => true,
                    _ => return Err(invalid()),
                },
                delay_samples: delay_samples.parse().map_err(|_| invalid())?,
                sends: fm_types::audio_bus::AudioSends::from_mask(
                    fm_types::audio_bus::AudioBusMask::from_token(sends).ok_or_else(invalid)?,
                ),
            };
            if !(-96_000..=24_000).contains(&status.gain_millidb)
                || !(-10_000..=10_000).contains(&status.balance_basis_points)
                || !(-10_000..=10_000).contains(&status.pan_basis_points)
                || status.delay_samples > 48_000
                || !inputs.insert(status.input.get())
            {
                return Err(CodecError::InvalidField {
                    field: "input_audio_strips",
                    value: entry.to_owned(),
                });
            }
            Ok(status)
        })
        .collect()
}

fn decode_overlays(
    fields: &mut Fields,
    field: &'static str,
) -> Result<Vec<OverlayStatus>, CodecError> {
    let value = fields.required(field)?;
    let entries = value.split(';').collect::<Vec<_>>();
    if entries.len() != 8 {
        return Err(CodecError::InvalidField { field, value });
    }
    let mut seen = [false; 8];
    entries
        .into_iter()
        .map(|entry| decode_overlay_status(entry, field, &mut seen))
        .collect()
}

fn decode_overlay_status(
    entry: &str,
    field: &'static str,
    seen: &mut [bool; 8],
) -> Result<OverlayStatus, CodecError> {
    let parts = entry.split(':').collect::<Vec<_>>();
    let [
        channel,
        source,
        active,
        opacity,
        transition,
        duration_frames,
        position,
        border,
        queue,
        outputs,
    ] = parts.as_slice()
    else {
        return Err(CodecError::InvalidField {
            field,
            value: entry.to_owned(),
        });
    };
    let channel_number: u8 = channel.parse().map_err(|_| CodecError::InvalidField {
        field,
        value: entry.to_owned(),
    })?;
    let channel =
        WireOverlayChannelId::new(channel_number).ok_or_else(|| CodecError::InvalidField {
            field,
            value: entry.to_owned(),
        })?;
    let index = usize::from(channel_number - 1);
    if seen[index] {
        return Err(CodecError::InvalidField {
            field,
            value: entry.to_owned(),
        });
    }
    seen[index] = true;
    let has_source = *source != "0";
    let source = if has_source {
        parse_input(source)
    } else {
        None
    };
    if has_source && source.is_none() {
        return Err(CodecError::InvalidField {
            field,
            value: entry.to_owned(),
        });
    }
    let active = match *active {
        "0" => false,
        "1" => true,
        _ => {
            return Err(CodecError::InvalidField {
                field,
                value: entry.to_owned(),
            });
        }
    };
    let opacity = opacity.parse().map_err(|_| CodecError::InvalidField {
        field,
        value: entry.to_owned(),
    })?;
    let transition = decode_overlay_transition((*transition).to_owned(), field)?;
    let duration_frames = duration_frames
        .parse()
        .map_err(|_| CodecError::InvalidField {
            field,
            value: entry.to_owned(),
        })?;
    validate_overlay_duration(duration_frames, field)?;
    let position = decode_overlay_position((*position).to_owned(), field)?;
    let border = decode_overlay_border((*border).to_owned(), field)?;
    let queued_sources = decode_overlay_queue(queue, entry, field)?;
    let included_outputs = decode_overlay_included_outputs(outputs, entry, field)?;
    Ok(OverlayStatus {
        channel,
        source,
        active,
        opacity,
        transition,
        duration_frames,
        position,
        border,
        queued_sources,
        included_outputs,
    })
}

fn decode_overlay_included_outputs(
    outputs: &str,
    entry: &str,
    field: &'static str,
) -> Result<Vec<WireOutputId>, CodecError> {
    if outputs.is_empty() {
        return Ok(Vec::new());
    }
    let included_outputs = outputs
        .split(',')
        .map(|output| NonZeroU128::new(output.parse().ok()?).map(WireOutputId::new))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| CodecError::InvalidField {
            field,
            value: entry.to_owned(),
        })?;
    let mut output_ids = BTreeSet::new();
    for output in &included_outputs {
        if !output_ids.insert(output.to_domain().get()) {
            return Err(CodecError::InvalidField {
                field,
                value: entry.to_owned(),
            });
        }
    }
    Ok(included_outputs)
}

fn decode_overlay_queue(
    value: &str,
    entry: &str,
    field: &'static str,
) -> Result<Vec<WireInputId>, CodecError> {
    if value.is_empty() {
        return Ok(Vec::new());
    }
    let values = value
        .split(',')
        .map(parse_input)
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| CodecError::InvalidField {
            field,
            value: entry.to_owned(),
        })?;
    if values.len() > 64 {
        return Err(CodecError::TooManyItems("overlay queue"));
    }
    Ok(values)
}

fn decode_stingers(fields: &mut Fields) -> Result<Vec<StingerStatus>, CodecError> {
    let value = fields.required("stingers")?;
    if value.is_empty() {
        return Ok(Vec::new());
    }
    let entries: Vec<_> = value.split(',').collect();
    if entries.len() > 8 {
        return Err(CodecError::TooManyItems("stingers"));
    }
    let mut seen = [false; 8];
    let mut stingers = Vec::with_capacity(entries.len());
    for entry in entries {
        let status = decode_stinger_status(entry).ok_or_else(|| invalid_stingers(&value))?;
        let slot_index = usize::from(status.slot.number() - 1);
        if seen[slot_index] {
            return Err(invalid_stingers(&value));
        }
        seen[slot_index] = true;
        stingers.push(status);
    }
    Ok(stingers)
}

fn decode_stinger_status(entry: &str) -> Option<StingerStatus> {
    let parts: Vec<_> = entry.split(':').collect();
    let [
        slot,
        media_input,
        preload,
        cut_point_frames,
        audio_policy,
        fallback,
        readiness,
    ] = parts.as_slice()
    else {
        return None;
    };
    Some(StingerStatus {
        slot: slot.parse().ok().and_then(WireStingerSlotId::new)?,
        media_input: parse_input(media_input)?,
        preload: match *preload {
            "0" => false,
            "1" => true,
            _ => return None,
        },
        cut_point_frames: cut_point_frames.parse().ok()?,
        audio_policy: match *audio_policy {
            "muted" => StingerAudioPolicy::Muted,
            "stinger_only" => StingerAudioPolicy::StingerOnly,
            "mix_with_program" => StingerAudioPolicy::MixWithProgram,
            _ => return None,
        },
        missing_media_fallback: match *fallback {
            "cut" => StingerMissingMediaFallback::Cut,
            "fade" => StingerMissingMediaFallback::Fade,
            "keep_program" => StingerMissingMediaFallback::KeepProgram,
            _ => return None,
        },
        readiness: match *readiness {
            "not_requested" => StingerReadiness::NotRequested,
            "ready" => StingerReadiness::Ready,
            "missing" => StingerReadiness::Missing,
            _ => return None,
        },
    })
}

fn invalid_stingers(value: &str) -> CodecError {
    CodecError::InvalidField {
        field: "stingers",
        value: value.to_owned(),
    }
}

/// `event=media_changed` (Protocol 2.37).
fn decode_media_changed(fields: &mut Fields) -> Result<EventPayload, CodecError> {
    let frame = fields.canonical_required("frame")?;
    let token = fields.required("operation")?;
    let operation = operation_payload_name(&token)
        .map(|name| decode_media_operation(name, &mut EventOperationFields(fields)))
        .transpose()?
        .flatten()
        .ok_or(CodecError::InvalidField {
            field: "operation",
            value: token,
        })?;
    Ok(EventPayload::MediaChanged {
        frame,
        operation,
        status: Box::new(decode_media_status(&mut |name| fields.required(name))?),
    })
}

#[allow(clippy::too_many_lines)] // one dispatch over every event
fn decode_event(fields: &mut Fields) -> Result<EventMessage, CodecError> {
    let event = fields.required("event")?;
    let payload = match event.as_str() {
        "input_order_changed" => EventPayload::InputOrderChanged {
            inputs: parse_input_ids(&fields.required("inputs")?)?,
        },
        "input_renamed" => EventPayload::InputRenamed {
            input: fields.input("input")?,
            name: fields.required("name")?,
        },
        "input_added" => {
            let input = fields.canonical_input("input")?;
            let name = decode_new_input_name(fields)?;
            let (mut network_stream, mut capture, mut system_audio, mut still, mut screen_capture) =
                (None, None, None, None, None);
            match fields.optional("kind").as_deref() {
                None => {}
                Some("network_stream") => {
                    network_stream = Some(Box::new(super::network_stream::decode_config(
                        fields,
                        super::network_stream::Secrets::Redacted,
                    )?));
                }
                Some("capture") => {
                    capture = Some(Box::new(super::capture::decode_config(fields)?));
                }
                Some("system_audio") => {
                    system_audio = Some(Box::new(super::system_audio::decode_config(fields)?));
                }
                Some(kind @ ("image" | "slideshow")) => {
                    still = super::still::decode_project_source(kind, fields)?.map(Box::new);
                }
                Some("screen_capture") => {
                    screen_capture = Some(Box::new(super::screen_capture::decode_config(fields)?));
                }
                Some(other) => {
                    return Err(CodecError::InvalidField {
                        field: "kind",
                        value: other.to_owned(),
                    });
                }
            }
            EventPayload::InputAdded {
                input,
                name,
                network_stream,
                capture,
                system_audio,
                still,
                screen_capture,
            }
        }
        "input_removed" => EventPayload::InputRemoved {
            input: fields.canonical_input("input")?,
        },
        "desired_switcher" => EventPayload::DesiredSwitcher {
            program: fields.input("program")?,
            preview: fields.input("preview")?,
            manual_transition: decode_manual_status(fields, ManualStatusFields::Unqualified)?,
            fade_to_black: decode_fade_to_black_state(fields, FadeToBlackStateFields::Unqualified)?,
            overlays: decode_overlays(fields, "overlays")?,
            input_audio_strips: decode_input_audio_strips(fields)?,
        },
        "stinger_slots_changed" => EventPayload::StingerSlotsChanged {
            program: fields.input("program")?,
            preview: fields.input("preview")?,
            manual_transition: decode_manual_status(fields, ManualStatusFields::Unqualified)?,
            fade_to_black: decode_fade_to_black_state(fields, FadeToBlackStateFields::Unqualified)?,
            stingers: decode_stingers(fields)?,
            overlays: decode_overlays(fields, "overlays")?,
            input_audio_strips: decode_input_audio_strips(fields)?,
        },
        "streams_changed" => EventPayload::StreamsChanged {
            streams: parse_stream_statuses(&fields.required("streams")?)?,
        },
        "stream_target_changed" => {
            let (target, entry) = super::stream_target::decode_changed(fields)?;
            EventPayload::StreamTargetChanged {
                target,
                entry: entry.map(Box::new),
                streams: parse_stream_statuses(&fields.required("streams")?)?,
            }
        }
        "recording_changed" => EventPayload::RecordingChanged {
            recorder: decode_recorder_slot(fields)?,
            active: fields.boolean("active")?,
        },
        "media_changed" => decode_media_changed(fields)?,
        "page_navigated" => EventPayload::PageNavigated {
            input: fields.canonical_input("input")?,
            frame: fields.canonical_required("frame")?,
            navigation: super::still::decode_navigation(fields)?,
        },
        "media_list_changed" => {
            let frame = fields.canonical_required("frame")?;
            let operation = fields.required("operation")?;
            let operation = ["create", "set", "navigate", "advance"]
                .into_iter()
                .find(|token| *token == operation)
                .ok_or(CodecError::InvalidField {
                    field: "operation",
                    value: operation,
                })?;
            let created = match fields.required("created")? {
                name if name == "-" => None,
                name => {
                    super::validate_new_input_name(&name)?;
                    Some(name)
                }
            };
            EventPayload::MediaListChanged {
                frame,
                operation,
                created,
                status: Box::new(super::media_list::decode_status(fields)?),
            }
        }

        "paged_changed" => EventPayload::PagedChanged {
            navigation: super::paged::decode_navigation(fields, "target")?,
            status: Box::new(super::paged::decode_status(fields)?),
        },
        "audio_mixer_changed" => {
            let operation = fields.required("operation")?;
            EventPayload::AudioMixerChanged(
                super::audio_mixer::decode_operation(&operation, fields)?.ok_or(
                    CodecError::InvalidField {
                        field: "operation",
                        value: operation,
                    },
                )?,
            )
        }
        "fade_to_black_output_changed" => EventPayload::FadeToBlackOutputChanged {
            output: decode_output(fields, "output")?,
            affected: fields.boolean("affected")?,
        },
        "fade_to_black_output_duration_changed" => EventPayload::FadeToBlackOutputDurationChanged {
            output: decode_output(fields, "output")?,
            duration_frames: super::audio_mixer::decode_optional_duration(
                fields.required("duration_frames")?,
            )?,
        },
        "fade_to_black_curve_changed" => EventPayload::FadeToBlackCurveChanged {
            curve: super::audio_mixer::decode_curve(fields.required("curve")?)?,
        },
        "safe_area_guides_changed" => EventPayload::SafeAreaGuidesChanged {
            guides: parse_safe_area_guides(fields, "guides")?,
        },
        "scope_monitor_changed" => EventPayload::ScopeMonitorChanged {
            settings: parse_scope_monitor(fields, "settings")?,
        },
        "capture_settings_changed" => EventPayload::CaptureSettingsChanged {
            input: fields.canonical_input("input")?,
            settings: Box::new(super::capture::decode_settings(fields)?),
        },
        "network_stream_changed" => EventPayload::NetworkStreamChanged {
            input: fields.canonical_input("input")?,
            config: Box::new(super::network_stream::decode_config(
                fields,
                super::network_stream::Secrets::Redacted,
            )?),
        },
        "alert_rules_changed" => EventPayload::AlertRulesChanged(
            super::alert_rules::decode_settings(&fields.required("alert_rules")?)?,
        ),
        "live_lan_changed" => {
            EventPayload::LiveLanChanged(super::live_lan::decode_changed(fields)?)
        }
        "replay_changed" => {
            let frame = fields.canonical_required("frame")?;
            let token = fields.required("operation")?;
            let operation = super::replay::decode_operation(&token, fields)?.ok_or(
                CodecError::InvalidField {
                    field: "operation",
                    value: token,
                },
            )?;
            EventPayload::ReplayChanged { frame, operation }
        }
        "reel_changed" => EventPayload::ReelChanged(Box::new(super::reel::decode_reel(fields)?)),
        "reel_removed" => EventPayload::ReelRemoved {
            reel: fields.canonical_required("reel")?,
        },
        "display_output_changed" => {
            let (slot, config) = super::display_output::decode_changed(fields)?;
            EventPayload::DisplayOutputChanged {
                slot,
                config: config.map(Box::new),
            }
        }
        "logical_output_changed" => {
            let (slot, config) = super::logical_output::decode_changed(fields)?;
            EventPayload::LogicalOutputChanged {
                slot,
                config: config.map(Box::new),
            }
        }
        "secondary_mix_changed" => {
            let (number, config) = super::secondary_mix::decode_changed(fields)?;
            EventPayload::SecondaryMixChanged {
                number,
                config: config.map(Box::new),
            }
        }
        "input_video_delay_changed" => EventPayload::InputVideoDelayChanged {
            input: fields.input("input")?,
            frames: fields.parse_required("frames")?,
            audio_delay_samples: fields.parse_required("audio_delay_samples")?,
        },
        "input_freeze_changed" => EventPayload::InputFreezeChanged {
            input: fields.input("input")?,
            frozen: fields.boolean("frozen")?,
        },
        "input_alias_effects_changed" => EventPayload::InputAliasEffectsChanged {
            input: fields.input("input")?,
            effects: super::scene_layout::decode_effect_list(&fields.required("effects")?)?,
        },
        "scene_flatten_changed" => EventPayload::SceneFlattenChanged {
            scene: fields.canonical_scene("scene")?,
            flatten: flatten_mode(fields)?,
        },
        "scene_layout_changed" => {
            let operation = fields.required("operation")?;
            let edit = super::scene_layer::decode_scene_layer_edit(&operation, fields)?.ok_or(
                CodecError::InvalidField {
                    field: "operation",
                    value: operation,
                },
            )?;
            let side = |fields: &mut Fields, name: &'static str| {
                let value = fields.canonical_required(name)?;
                u32::try_from(value).map_err(|_| CodecError::InvalidField {
                    field: name,
                    value: value.to_string(),
                })
            };
            let width = side(fields, "layout_width")?;
            let height = side(fields, "layout_height")?;
            let flatten = flatten_mode(fields)?;
            let mut layout = decode_scene_layout(width, height, &fields.required("layers")?)?;
            layout.flatten = flatten;
            EventPayload::SceneLayoutChanged {
                edit,
                layout: Box::new(layout),
            }
        }
        "input_lifecycle_changed" => {
            let operation = fields.required("operation")?;
            EventPayload::InputLifecycleChanged {
                operation: super::input_lifecycle::decode_lifecycle_operation(&operation, fields)?
                    .ok_or(CodecError::InvalidField {
                        field: "operation",
                        value: operation,
                    })?,
                added: super::input_lifecycle::decode_added(&fields.required("added")?)?,
                refused: super::input_lifecycle::decode_refused(&fields.required("refused")?)?,
            }
        }
        "transition_favorite_changed" => EventPayload::TransitionFavoriteChanged {
            slot: decode_favorite_slot(fields.required("slot")?, "slot")?,
            favorite: decode_favorite(&fields.required("favorite")?, "favorite")?,
        },
        "edit_lock_changed" => EventPayload::EditLockChanged {
            scope: decode_edit_lock_scope(fields)?,
            locked: fields.boolean("locked")?,
        },
        "title_changed" => EventPayload::TitleChanged {
            input: fields.canonical_input("input")?,
            field_revision: fields.canonical_required("field_revision")?,
            fields: decode_title_fields(&fields.required("fields")?)?,
            overlays: decode_overlays(fields, "overlays")?,
        },
        "title_exposure_changed" => {
            let inputs = parse_input_ids(&fields.required("inputs")?)?;
            validate_animation_inputs(&inputs)?;
            EventPayload::TitleExposureChanged {
                inputs,
                fields: super::title::decode_title_exposure_list(&fields.required("fields")?)?,
            }
        }
        "cue_list_changed" => {
            EventPayload::CueListChanged(Box::new(super::cue::decode_list(fields)?))
        }
        "cue_list_removed" => EventPayload::CueListRemoved {
            list: super::cue::decode_list_id(fields)?,
        },
        "cue_run_changed" => EventPayload::CueRunChanged(Box::new(crate::CueRunChange {
            list: super::cue::decode_list_id(fields)?,
            frame: fields.canonical_required("frame")?,
            state: super::cue::decode_state(&fields.required("state")?)?,
            fired: super::cue::decode_fired(&fields.required("fired")?)?,
            program: fields.input("program")?,
            preview: fields.input("preview")?,
            manual_transition: decode_manual_status(fields, ManualStatusFields::Unqualified)?,
            fade_to_black: decode_fade_to_black_state(fields, FadeToBlackStateFields::Unqualified)?,
            overlays: decode_overlays(fields, "overlays")?,
            input_audio_strips: decode_input_audio_strips(fields)?,
            streams: parse_stream_statuses(&fields.required("streams")?)?,
            recordings: parse_recording_statuses(&fields.required("recordings")?)?,
            playlist: decode_playlist_state(fields.required("playlist")?)?,
            titles: super::cue::decode_titles(&fields.required("titles")?)?,
            media: super::cue::decode_media(&fields.required("media")?)?,
            scripts: super::cue::decode_scripts(&fields.required("scripts")?)?,
        })),
        "script_changed" => {
            EventPayload::ScriptChanged(Box::new(super::script::decode_status(fields)?))
        }
        "script_removed" => EventPayload::ScriptRemoved {
            script: super::script::decode_script_id(fields)?,
        },
        "script_ran" => EventPayload::ScriptRan(Box::new(crate::ScriptRunChange {
            script: super::script::decode_script_id(fields)?,
            frame: fields.canonical_required("frame")?,
            actions: fields.canonical_u32("actions")?,
            instructions: fields.canonical_u32("instructions")?,
            run: super::script::decode_run(&fields.required("run")?)?,
            program: fields.input("program")?,
            preview: fields.input("preview")?,
            manual_transition: decode_manual_status(fields, ManualStatusFields::Unqualified)?,
            fade_to_black: decode_fade_to_black_state(fields, FadeToBlackStateFields::Unqualified)?,
            overlays: decode_overlays(fields, "overlays")?,
            input_audio_strips: decode_input_audio_strips(fields)?,
            streams: parse_stream_statuses(&fields.required("streams")?)?,
            recordings: parse_recording_statuses(&fields.required("recordings")?)?,
            playlist: decode_playlist_state(fields.required("playlist")?)?,
            titles: super::cue::decode_titles(&fields.required("titles")?)?,
            media: super::cue::decode_media(&fields.required("media")?)?,
        })),
        "shortcut_changed" => {
            EventPayload::ShortcutChanged(Box::new(super::shortcut::decode_status(fields)?))
        }
        "shortcut_removed" => EventPayload::ShortcutRemoved {
            shortcut: super::shortcut::decode_shortcut_id(fields)?,
        },
        "shortcut_fired" => EventPayload::ShortcutFired(Box::new(crate::ShortcutFireChange {
            shortcut: super::shortcut::decode_shortcut_id(fields)?,
            frame: fields.canonical_required("frame")?,
            actions: fields.canonical_u32("actions")?,
            program: fields.input("program")?,
            preview: fields.input("preview")?,
            manual_transition: decode_manual_status(fields, ManualStatusFields::Unqualified)?,
            fade_to_black: decode_fade_to_black_state(fields, FadeToBlackStateFields::Unqualified)?,
            overlays: decode_overlays(fields, "overlays")?,
            input_audio_strips: decode_input_audio_strips(fields)?,
            streams: parse_stream_statuses(&fields.required("streams")?)?,
            recordings: parse_recording_statuses(&fields.required("recordings")?)?,
            playlist: decode_playlist_state(fields.required("playlist")?)?,
            titles: super::cue::decode_titles(&fields.required("titles")?)?,
            media: super::cue::decode_media(&fields.required("media")?)?,
            scripts: super::cue::decode_scripts(&fields.required("scripts")?)?,
        })),
        "script_run_changed" => EventPayload::ScriptRunChanged {
            script: super::script::decode_script_id(fields)?,
            frame: fields.canonical_required("frame")?,
            run: super::script::decode_run(&fields.required("run")?)?,
        },
        "script_runs_stopped" => EventPayload::ScriptRunsStopped {
            frame: fields.canonical_required("frame")?,
            scripts: super::script::decode_script_list(&fields.required("scripts")?)?,
        },
        "playlist_changed" => EventPayload::PlaylistChanged {
            frame: fields.canonical_required("frame")?,
            loop_mode: parse_playlist_loop(fields.required("loop")?)?,
            entries: decode_playlist_entries(&fields.required("entries")?)?,
            state: decode_playlist_state(fields.required("state")?)?,
            program: fields.canonical_input("program")?,
            preview: fields.canonical_input("preview")?,
        },
        "grade_changed" => EventPayload::GradeChanged(decode_grade_change(fields)?),
        "animation_preset_changed" => {
            EventPayload::AnimationPresetChanged(decode_animation_preset_change(fields)?)
        }
        "title_animation_changed" => {
            let inputs = parse_input_ids(&fields.required("inputs")?)?;
            validate_animation_inputs(&inputs)?;
            EventPayload::TitleAnimationChanged {
                inputs,
                animation_revision: fields.canonical_required("animation_revision")?,
                clip: Box::new(decode_clip(&fields.required("clip")?)?),
            }
        }
        "scene_animation_changed" => {
            let inputs = parse_input_ids(&fields.required("inputs")?)?;
            validate_animation_inputs(&inputs)?;
            EventPayload::SceneAnimationChanged {
                inputs,
                animation_revision: fields.canonical_required("animation_revision")?,
                clip: Box::new(decode_scene_clip(&fields.required("clip")?)?),
            }
        }
        _ => {
            return Err(CodecError::InvalidField {
                field: "event",
                value: event,
            });
        }
    };
    let cursor = decode_cursor(fields)?;
    let edit_history = decode_edit_history(fields, cursor.revision)?;
    Ok(EventMessage {
        cursor,
        payload,
        edit_history,
    })
}

fn parse_input(value: &str) -> Option<WireInputId> {
    Some(WireInputId::new(NonZeroU128::new(value.parse().ok()?)?))
}

fn decode_server_identity(fields: &mut Fields) -> Result<ServerIdentity, CodecError> {
    Ok(ServerIdentity {
        engine_id: fields.required("engine_id")?,
        project_id: fields.required("project_id")?,
        state_epoch: fields.parse_required("state_epoch")?,
        log_id: fields.required("log_id")?,
    })
}

fn decode_resume_cursor(
    fields: &mut Fields,
    prefix: &'static str,
) -> Result<ResumeCursor, CodecError> {
    let (engine, project, epoch, log, revision) = match prefix {
        "resume" => (
            "resume_engine_id",
            "resume_project_id",
            "resume_state_epoch",
            "resume_log_id",
            "resume_revision",
        ),
        "applied" => (
            "applied_engine_id",
            "applied_project_id",
            "applied_state_epoch",
            "applied_log_id",
            "applied_revision",
        ),
        _ => unreachable!("cursor prefixes are fixed by the wire schema"),
    };
    Ok(ResumeCursor {
        server: ServerIdentity {
            engine_id: fields.required(engine)?,
            project_id: fields.required(project)?,
            state_epoch: fields.parse_required(epoch)?,
            log_id: fields.required(log)?,
        },
        revision: fields.parse_required(revision)?,
    })
}

fn decode_handshake_request(fields: &mut Fields) -> Result<HandshakeRequest, CodecError> {
    let protocol_value = fields.required("protocol")?;
    let protocol = parse_version(&protocol_value).ok_or(CodecError::InvalidField {
        field: "protocol",
        value: protocol_value,
    })?;
    let client_type_value = fields.required("client_type")?;
    let client_type = parse_client_type(&client_type_value).ok_or(CodecError::InvalidField {
        field: "client_type",
        value: client_type_value,
    })?;
    let role_value = fields.required("desired_role")?;
    let desired_role = parse_role(&role_value).ok_or(CodecError::InvalidField {
        field: "desired_role",
        value: role_value,
    })?;
    let resume_cursor = if fields.boolean("resume")? {
        Some(decode_resume_cursor(fields, "resume")?)
    } else {
        None
    };
    Ok(HandshakeRequest {
        protocol,
        build: fields.required("build")?,
        client_type,
        desired_role,
        resume_cursor,
    })
}

fn decode_handshake_response(fields: &mut Fields) -> Result<HandshakeResponse, CodecError> {
    let protocol_value = fields.required("protocol")?;
    let protocol = parse_version(&protocol_value).ok_or(CodecError::InvalidField {
        field: "protocol",
        value: protocol_value,
    })?;
    let role_value = fields.required("granted_role")?;
    let granted_role = parse_role(&role_value).ok_or(CodecError::InvalidField {
        field: "granted_role",
        value: role_value,
    })?;
    let permissions = parse_string_list(&fields.required("permissions")?)?;
    let capabilities = decode_capability_summary(fields)?;
    let server = decode_server_identity(fields)?;
    let current_revision = fields.parse_required("current_revision")?;
    let outcome_value = fields.required("outcome")?;
    let outcome = match outcome_value.as_str() {
        "snapshot" => {
            let reason_value = fields.required("snapshot_reason")?;
            let reason = parse_snapshot_reason(&reason_value).ok_or(CodecError::InvalidField {
                field: "snapshot_reason",
                value: reason_value,
            })?;
            HandshakeOutcome::Snapshot { reason }
        }
        "resume" => {
            let cursor = decode_resume_cursor(fields, "resume")?;
            if cursor.server != server || cursor.revision > current_revision {
                return Err(CodecError::InvalidField {
                    field: "resume_revision",
                    value: cursor.revision.to_string(),
                });
            }
            HandshakeOutcome::Resume { cursor }
        }
        "rejected" => HandshakeOutcome::Rejected {
            error: decode_structured_error(fields)?,
        },
        _ => {
            return Err(CodecError::InvalidField {
                field: "outcome",
                value: outcome_value,
            });
        }
    };
    Ok(HandshakeResponse {
        protocol,
        granted_role,
        permissions,
        capabilities,
        server,
        current_revision,
        outcome,
    })
}

fn decode_durable_batch(fields: &mut Fields) -> Result<DurableEventBatch, CodecError> {
    let server = decode_server_identity(fields)?;
    let revision = fields.parse_required("revision")?;
    let events_value = fields.required("events")?;
    let events = parse_durable_events(&events_value)?;
    for (expected, event) in events.iter().enumerate() {
        if usize::from(event.sequence) != expected {
            return Err(CodecError::InvalidField {
                field: "events",
                value: events_value,
            });
        }
    }
    Ok(DurableEventBatch {
        cursor: ResumeCursor { server, revision },
        events,
    })
}

fn decode_durable_gap(fields: &mut Fields) -> Result<DurableGap, CodecError> {
    let gap = DurableGap {
        server: decode_server_identity(fields)?,
        requested_after_revision: fields.parse_required("requested_after_revision")?,
        available_from_revision: fields.parse_required("available_from_revision")?,
        current_revision: fields.parse_required("current_revision")?,
    };
    if gap.requested_after_revision.saturating_add(1) >= gap.available_from_revision
        || gap.available_from_revision > gap.current_revision
    {
        return Err(CodecError::InvalidField {
            field: "available_from_revision",
            value: gap.available_from_revision.to_string(),
        });
    }
    Ok(gap)
}

/// Decodes `input_availability`'s `offline` field: `-` or a reason token.
fn decode_offline_reason(
    fields: &mut Fields,
) -> Result<Option<crate::InputOfflineReason>, CodecError> {
    let value = fields.required("offline")?;
    if value == "-" {
        return Ok(None);
    }
    crate::InputOfflineReason::from_token(&value)
        .map(Some)
        .ok_or(CodecError::InvalidField {
            field: "offline",
            value,
        })
}

#[allow(clippy::too_many_lines)]
fn decode_runtime_event(fields: &mut Fields) -> Result<RuntimeEventMessage, CodecError> {
    let server = decode_server_identity(fields)?;
    let revision = fields.parse_required("revision")?;
    let generation = fields.parse_required("generation")?;
    let sequence = fields.parse_required("sequence")?;
    let event_value = fields.required("event")?;
    let event = match event_value.as_str() {
        "accepted" => RuntimeLifecycleEvent::Accepted,
        "preparing" => RuntimeLifecycleEvent::Preparing,
        "scheduled" => RuntimeLifecycleEvent::Scheduled {
            domains: parse_runtime_domains(&fields.required("domains")?)?,
        },
        "realized" => RuntimeLifecycleEvent::Realized {
            domain: fields.required("domain")?,
            manual_transition: decode_manual_status(fields, ManualStatusFields::Unqualified)?,
            fade_to_black: decode_fade_to_black_state(fields, FadeToBlackStateFields::Unqualified)?,
        },
        "failed" => {
            let disposition_value = fields.required("disposition")?;
            let disposition =
                parse_failure_disposition(&disposition_value).ok_or(CodecError::InvalidField {
                    field: "disposition",
                    value: disposition_value,
                })?;
            RuntimeLifecycleEvent::Failed {
                error: decode_structured_error(fields)?,
                disposition,
            }
        }
        "input_availability" => RuntimeLifecycleEvent::InputAvailability {
            input: fields.canonical_input("input")?,
            offline: decode_offline_reason(fields)?,
        },
        "superseded" => RuntimeLifecycleEvent::Superseded {
            by_revision: fields.parse_required("by_revision")?,
        },
        "display_output_status" => RuntimeLifecycleEvent::DisplayOutputStatus(
            super::display_output::decode_status(fields)?,
        ),
        "display_inventory" => RuntimeLifecycleEvent::DisplayInventory(
            super::display_output::decode_inventory(fields)?,
        ),
        "capture_status" => {
            let (input, status) = super::capture::decode_status(fields)?;
            RuntimeLifecycleEvent::CaptureStatus {
                input,
                status: Box::new(status),
            }
        }
        "capture_devices" => {
            RuntimeLifecycleEvent::CaptureDevices(super::capture::decode_inventory(fields)?)
        }
        "live_lan_status" => {
            RuntimeLifecycleEvent::LiveLanStatus(super::live_lan::decode_status(fields)?)
        }
        "scoreboard_expired" => {
            let clock = fields.required("clock")?;
            let clock = match clock.as_str() {
                "game" => crate::ScoreboardExpiredClock::Game,
                "shot" => crate::ScoreboardExpiredClock::Shot,
                _ => {
                    return Err(CodecError::InvalidField {
                        field: "clock",
                        value: clock,
                    });
                }
            };
            RuntimeLifecycleEvent::ScoreboardExpired {
                input: fields.canonical_input("input")?,
                clock,
                frame: fields.canonical_required("frame")?,
            }
        }
        "slideshow_page" => RuntimeLifecycleEvent::SlideshowPage {
            input: fields.canonical_input("input")?,
            status: Box::new(super::still::decode_page_status(fields)?),
        },
        "screen_capture_status" => {
            let (input, status) = super::screen_capture::decode_status(fields)?;
            RuntimeLifecycleEvent::ScreenCaptureStatus {
                input,
                status: Box::new(status),
            }
        }
        "system_audio_status" => {
            let (input, status) = super::system_audio::decode_status(fields)?;
            RuntimeLifecycleEvent::SystemAudioStatus {
                input,
                status: Box::new(status),
            }
        }
        "network_stream_status" => {
            let (input, status) = super::network_stream::decode_status(fields)?;
            RuntimeLifecycleEvent::NetworkStreamStatus {
                input,
                status: Box::new(status),
            }
        }
        "media" => RuntimeLifecycleEvent::Media {
            frame: fields.canonical_required("frame")?,
            events: decode_media_events(&fields.required("media_events")?)?,
            status: Box::new(decode_media_status(&mut |name| fields.required(name))?),
        },
        "paged" => RuntimeLifecycleEvent::Paged {
            status: Box::new(super::paged::decode_status(fields)?),
        },
        "media_list" => RuntimeLifecycleEvent::MediaList {
            status: Box::new(super::media_list::decode_status(fields)?),
        },
        _ => {
            return Err(CodecError::InvalidField {
                field: "event",
                value: event_value,
            });
        }
    };
    Ok(RuntimeEventMessage {
        server,
        revision,
        generation,
        sequence,
        event,
    })
}

#[derive(Clone, Copy)]
enum ManualStatusFields {
    Desired,
    Realized,
    Unqualified,
}

fn decode_manual_status(
    fields: &mut Fields,
    names: ManualStatusFields,
) -> Result<ManualTransitionStatus, CodecError> {
    let (active, kind, from, to, interval_start, position) = match names {
        ManualStatusFields::Desired => (
            "desired_manual_active",
            "desired_manual_kind",
            "desired_manual_from",
            "desired_manual_to",
            "desired_manual_interval_start_basis_points",
            "desired_manual_position_basis_points",
        ),
        ManualStatusFields::Realized => (
            "realized_manual_active",
            "realized_manual_kind",
            "realized_manual_from",
            "realized_manual_to",
            "realized_manual_interval_start_basis_points",
            "realized_manual_position_basis_points",
        ),
        ManualStatusFields::Unqualified => (
            "manual_active",
            "manual_kind",
            "manual_from",
            "manual_to",
            "manual_interval_start_basis_points",
            "manual_position_basis_points",
        ),
    };
    let active_value = fields.boolean(active)?;
    if !active_value {
        return Ok(ManualTransitionStatus::Inactive);
    }
    let kind_value = fields.required(kind)?;
    let duration = if kind_value.starts_with("stinger_") {
        Some(fields.parse_required(match names {
            ManualStatusFields::Desired => "desired_manual_duration_frames",
            ManualStatusFields::Realized => "realized_manual_duration_frames",
            ManualStatusFields::Unqualified => "manual_duration_frames",
        })?)
    } else {
        None
    };
    let kind = ManualTransitionKind::from_token(&kind_value, duration).ok_or(
        CodecError::InvalidField {
            field: kind,
            value: kind_value,
        },
    )?;
    let from_value = fields.required(from)?;
    let from_input = parse_input(&from_value).ok_or(CodecError::InvalidField {
        field: from,
        value: from_value,
    })?;
    let to_value = fields.required(to)?;
    let to_input = parse_input(&to_value).ok_or(CodecError::InvalidField {
        field: to,
        value: to_value,
    })?;
    let interval_value: u16 = fields.parse_required(interval_start)?;
    let interval_start_position =
        ManualTransitionPosition::new(interval_value).ok_or(CodecError::InvalidField {
            field: interval_start,
            value: interval_value.to_string(),
        })?;
    let position_value: u16 = fields.parse_required(position)?;
    let exact_position =
        ManualTransitionPosition::new(position_value).ok_or(CodecError::InvalidField {
            field: position,
            value: position_value.to_string(),
        })?;
    Ok(ManualTransitionStatus::Active(ManualTransitionState {
        kind,
        from: from_input,
        to: to_input,
        interval_start: interval_start_position,
        position: exact_position,
    }))
}

#[derive(Clone, Copy)]
enum FadeToBlackStateFields {
    Desired,
    Realized,
    Unqualified,
}

fn decode_fade_to_black_state(
    fields: &mut Fields,
    names: FadeToBlackStateFields,
) -> Result<FadeToBlackState, CodecError> {
    let (target_active, position) = match names {
        FadeToBlackStateFields::Desired => (
            "desired_ftb_target_active",
            "desired_ftb_position_numerator",
        ),
        FadeToBlackStateFields::Realized => (
            "realized_ftb_target_active",
            "realized_ftb_position_numerator",
        ),
        FadeToBlackStateFields::Unqualified => ("ftb_target_active", "ftb_position_numerator"),
    };
    Ok(FadeToBlackState {
        target_active: fields.boolean(target_active)?,
        position: FadeToBlackPosition::new(fields.parse_required(position)?),
    })
}

fn decode_heartbeat(fields: &mut Fields) -> Result<HeartbeatMessage, CodecError> {
    let server = decode_server_identity(fields)?;
    let sequence = fields.parse_required("sequence")?;
    let sent_at_ms = fields.parse_required("sent_at_ms")?;
    let last_applied = if fields.boolean("applied")? {
        let cursor = decode_resume_cursor(fields, "applied")?;
        if cursor.server != server {
            return Err(CodecError::InvalidField {
                field: "applied_engine_id",
                value: cursor.server.engine_id,
            });
        }
        Some(cursor)
    } else {
        None
    };
    Ok(HeartbeatMessage {
        server,
        sequence,
        sent_at_ms,
        last_applied,
    })
}

fn decode_heartbeat_acknowledgement(
    fields: &mut Fields,
) -> Result<HeartbeatAcknowledgementMessage, CodecError> {
    Ok(HeartbeatAcknowledgementMessage {
        server: decode_server_identity(fields)?,
        heartbeat_sequence: fields.parse_required("heartbeat_sequence")?,
        received_at_ms: fields.parse_required("received_at_ms")?,
    })
}

fn decode_stream_status(fields: &mut Fields) -> Result<StreamStatusMessage, CodecError> {
    let server = decode_server_identity(fields)?;
    let sequence = fields.parse_required("sequence")?;
    let samples_value = fields.required("samples")?;
    if samples_value.is_empty() {
        return Err(CodecError::InvalidField {
            field: "samples",
            value: samples_value,
        });
    }
    let entries: Vec<_> = samples_value.split(';').collect();
    if entries.len() > MAX_STREAM_SAMPLES {
        return Err(CodecError::TooManyItems("samples"));
    }
    let mut previous = None;
    let samples = entries
        .into_iter()
        .map(|entry| decode_stream_status_sample(entry, &mut previous))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(StreamStatusMessage {
        server,
        sequence,
        samples,
    })
}

/// The ten required colon-separated `stream_status` sample fields (Protocol
/// 2.52) plus the optional trailing
/// `local=<segments>:<target_duration_ms>:<free_bytes>` triple, split from
/// one sample entry.
struct StreamSampleFields<'a> {
    target: &'a str,
    realized: &'a str,
    connected: &'a str,
    muxed_bytes: &'a str,
    enqueued_pairs: &'a str,
    dropped_pairs: &'a str,
    reconnects: &'a str,
    uptime_ms: &'a str,
    bitrate_kbps: &'a str,
    failure: &'a str,
    local: Option<(&'a str, &'a str, &'a str)>,
}

/// Splits one sample entry into its fields, refusing any shape other than the
/// exact ten-field form or that form plus the local triple.
fn split_stream_status_sample(entry: &str) -> Option<StreamSampleFields<'_>> {
    let parts = entry.split(':').collect::<Vec<_>>();
    match parts.as_slice() {
        [
            target,
            realized,
            connected,
            muxed_bytes,
            enqueued_pairs,
            dropped_pairs,
            reconnects,
            uptime_ms,
            bitrate_kbps,
            failure,
        ] => Some(StreamSampleFields {
            target,
            realized,
            connected,
            muxed_bytes,
            enqueued_pairs,
            dropped_pairs,
            reconnects,
            uptime_ms,
            bitrate_kbps,
            failure,
            local: None,
        }),
        [
            target,
            realized,
            connected,
            muxed_bytes,
            enqueued_pairs,
            dropped_pairs,
            reconnects,
            uptime_ms,
            bitrate_kbps,
            failure,
            local_segments,
            local_target_duration_ms,
            local_free_bytes,
        ] => Some(StreamSampleFields {
            target,
            realized,
            connected,
            muxed_bytes,
            enqueued_pairs,
            dropped_pairs,
            reconnects,
            uptime_ms,
            bitrate_kbps,
            failure,
            local: Some((
                local_segments.strip_prefix("local=")?,
                local_target_duration_ms,
                local_free_bytes,
            )),
        }),
        _ => None,
    }
}

/// Parses one sample's trailing local triple and enforces the wire bounds.
fn parse_stream_local_status(
    entry: &str,
    segments: &str,
    target_duration_ms: &str,
    free_bytes: &str,
) -> Result<StreamLocalStatus, CodecError> {
    let invalid = || CodecError::InvalidField {
        field: "samples",
        value: entry.to_owned(),
    };
    let segments: u32 = segments.parse().map_err(|_| invalid())?;
    let target_duration_ms: u32 = target_duration_ms.parse().map_err(|_| invalid())?;
    let free_bytes: u64 = free_bytes.parse().map_err(|_| invalid())?;
    if segments > MAX_STREAM_LOCAL_SEGMENTS
        || target_duration_ms > MAX_STREAM_LOCAL_TARGET_DURATION_MS
    {
        return Err(invalid());
    }
    Ok(StreamLocalStatus {
        segments,
        target_duration_ms,
        free_bytes,
    })
}

/// Decodes one `;`-separated `stream_status` sample, enforcing the strictly
/// ascending target order through `previous`.
fn decode_stream_status_sample(
    entry: &str,
    previous: &mut Option<NonZeroU128>,
) -> Result<StreamStatusSample, CodecError> {
    let invalid = || CodecError::InvalidField {
        field: "samples",
        value: entry.to_owned(),
    };
    let Some(fields) = split_stream_status_sample(entry) else {
        return Err(invalid());
    };
    let target = fields
        .target
        .parse::<u128>()
        .ok()
        .and_then(NonZeroU128::new)
        .map(WireStreamTargetId::new)
        .ok_or_else(invalid)?;
    if previous.is_some_and(|id| target.get() <= id) {
        return Err(invalid());
    }
    *previous = Some(target.get());
    let realized = parse_stream_realized_state(fields.realized).ok_or_else(invalid)?;
    let connected = match fields.connected {
        "0" => false,
        "1" => true,
        _ => return Err(invalid()),
    };
    let failure = if fields.failure.is_empty() {
        None
    } else {
        Some(crate::OutputFailure::parse(fields.failure).ok_or_else(invalid)?)
    };
    let local = match fields.local {
        Some((segments, target_duration_ms, free_bytes)) => Some(parse_stream_local_status(
            entry,
            segments,
            target_duration_ms,
            free_bytes,
        )?),
        None => None,
    };
    Ok(StreamStatusSample {
        target,
        realized,
        connected,
        muxed_bytes: fields.muxed_bytes.parse().map_err(|_| invalid())?,
        enqueued_pairs: fields.enqueued_pairs.parse().map_err(|_| invalid())?,
        dropped_pairs: fields.dropped_pairs.parse().map_err(|_| invalid())?,
        reconnects: fields.reconnects.parse().map_err(|_| invalid())?,
        uptime_ms: fields.uptime_ms.parse().map_err(|_| invalid())?,
        bitrate_kbps: fields.bitrate_kbps.parse().map_err(|_| invalid())?,
        failure,
        local,
    })
}

fn decode_scope_report(fields: &mut Fields) -> Result<crate::ScopeReportMessage, CodecError> {
    let server = decode_server_identity(fields)?;
    let sequence = fields.parse_required("sequence")?;
    let frame = fields.parse_required("frame")?;
    let settings = parse_scope_monitor(fields, "settings")?;
    let origin_value = fields.required("origin")?;
    let origin = match origin_value.as_str() {
        "simulated" => crate::MonitorFrameOrigin::Simulated,
        "native" => crate::MonitorFrameOrigin::Native,
        _ => {
            return Err(CodecError::InvalidField {
                field: "origin",
                value: origin_value,
            });
        }
    };
    let waveform = decode_scope_grid(
        fields,
        "waveform",
        settings.scopes[0],
        crate::SCOPE_REPORT_WAVEFORM_CELLS,
    )?;
    let parade = decode_scope_grid(
        fields,
        "parade",
        settings.scopes[1],
        crate::SCOPE_REPORT_PARADE_CELLS,
    )?;
    let vectorscope = decode_scope_grid(
        fields,
        "vectorscope",
        settings.scopes[2],
        crate::SCOPE_REPORT_VECTORSCOPE_CELLS,
    )?;
    let histogram = decode_scope_grid(
        fields,
        "histogram",
        settings.scopes[3],
        crate::SCOPE_REPORT_HISTOGRAM_CELLS,
    )?;
    let message = crate::ScopeReportMessage {
        server,
        sequence,
        frame,
        settings,
        origin,
        waveform,
        parade,
        vectorscope,
        histogram,
    };
    message
        .validate()
        .map_err(|error| CodecError::InvalidField {
            field: "scope_report",
            value: error.to_string(),
        })?;
    Ok(message)
}

fn decode_scope_grid(
    fields: &mut Fields,
    name: &'static str,
    selected: bool,
    expected: usize,
) -> Result<Option<Vec<u16>>, CodecError> {
    let value = fields.required(name)?;
    if !selected {
        if value == "-" {
            return Ok(None);
        }
        return Err(CodecError::InvalidField { field: name, value });
    }
    if value == "-" {
        return Err(CodecError::InvalidField { field: name, value });
    }
    let Some(bytes) = crate::monitor_image::base64url_decode(&value) else {
        return Err(CodecError::InvalidField { field: name, value });
    };
    if bytes.len() != expected * 2 {
        return Err(CodecError::InvalidField { field: name, value });
    }
    Ok(Some(
        bytes
            .chunks_exact(2)
            .map(|chunk| u16::from_be_bytes([chunk[0], chunk[1]]))
            .collect(),
    ))
}

fn decode_monitor_frame(fields: &mut Fields) -> Result<MonitorFrameMessage, CodecError> {
    let server = decode_server_identity(fields)?;
    let tap_value = fields.required("tap")?;
    let tap = match tap_value.as_str() {
        "preview" => MonitorTap::Preview,
        "program" => MonitorTap::Program,
        _ => {
            return Err(CodecError::InvalidField {
                field: "tap",
                value: tap_value,
            });
        }
    };
    let sequence = fields.parse_required("sequence")?;
    let frame = fields.parse_required("frame")?;
    let input = fields.input("input")?;
    let origin_value = fields.required("origin")?;
    let origin = match origin_value.as_str() {
        "simulated" => MonitorFrameOrigin::Simulated,
        "native" => MonitorFrameOrigin::Native,
        _ => {
            return Err(CodecError::InvalidField {
                field: "origin",
                value: origin_value,
            });
        }
    };
    let width = fields.parse_required("width")?;
    let height = fields.parse_required("height")?;
    let part = fields.parse_required("part")?;
    let parts = fields.parse_required("parts")?;
    let data_value = fields.required("data")?;
    let encoded_limit = (super::MAX_MONITOR_FRAME_PART_BYTES * 4).div_ceil(3);
    let data = if data_value.len() > encoded_limit {
        None
    } else {
        crate::monitor_image::base64url_decode(&data_value)
    }
    .ok_or_else(|| CodecError::InvalidField {
        field: "data",
        value: format!("{} characters", data_value.len()),
    })?;
    super::validate_monitor_frame(width, height, part, parts, data.len())?;
    Ok(MonitorFrameMessage {
        server,
        tap,
        sequence,
        frame,
        input,
        origin,
        width,
        height,
        part,
        parts,
        data,
    })
}

fn decode_input_thumbnail(fields: &mut Fields) -> Result<crate::InputThumbnailMessage, CodecError> {
    let server = decode_server_identity(fields)?;
    let input = fields.canonical_input("input")?;
    let item = fields
        .canonical_optional("item")?
        .map(|item| {
            u32::try_from(item)
                .ok()
                .filter(|item| (1..=crate::MAX_MEDIA_LIST_ITEM_ID).contains(item))
                .ok_or(CodecError::InvalidField {
                    field: "item",
                    value: item.to_string(),
                })
        })
        .transpose()?;
    let sequence = fields.canonical_required("sequence")?;
    let origin_value = fields.required("origin")?;
    let origin = match origin_value.as_str() {
        "simulated" => MonitorFrameOrigin::Simulated,
        "native" => MonitorFrameOrigin::Native,
        _ => {
            return Err(CodecError::InvalidField {
                field: "origin",
                value: origin_value,
            });
        }
    };
    let age_ms = fields.canonical_u32("age_ms")?;
    let dimension = |fields: &mut Fields, name: &'static str| {
        let value = fields.canonical_u32(name)?;
        u16::try_from(value).map_err(|_| CodecError::InvalidField {
            field: name,
            value: value.to_string(),
        })
    };
    let width = dimension(fields, "width")?;
    let height = dimension(fields, "height")?;
    let data_value = fields.required("data")?;
    let encoded_limit = (crate::MAX_INPUT_THUMBNAIL_BYTES * 4).div_ceil(3);
    let data = if data_value.len() > encoded_limit {
        None
    } else {
        crate::monitor_image::base64url_decode(&data_value)
    }
    .ok_or_else(|| CodecError::InvalidField {
        field: "data",
        value: format!("{} characters", data_value.len()),
    })?;
    super::validate_input_thumbnail(width, height, data.len())?;
    Ok(crate::InputThumbnailMessage {
        server,
        input,
        item,
        sequence,
        origin,
        age_ms,
        width,
        height,
        data,
    })
}

fn decode_audio_meters(fields: &mut Fields) -> Result<AudioMetersMessage, CodecError> {
    let server = decode_server_identity(fields)?;
    let sequence = fields.parse_required("sequence")?;
    let frame = fields.parse_required("frame")?;
    let start_sample: u64 = fields.parse_required("start_sample")?;
    let end_sample: u64 = fields.parse_required("end_sample")?;
    let master_value = fields.required("master")?;
    let master = decode_meter_channels(&master_value, "master")?;
    if !(1..=MAX_AUDIO_METER_CHANNELS).contains(&master.len()) {
        return Err(CodecError::InvalidField {
            field: "master",
            value: master_value,
        });
    }
    if end_sample <= start_sample {
        return Err(CodecError::InvalidField {
            field: "end_sample",
            value: end_sample.to_string(),
        });
    }
    let inputs_value = fields.required("inputs")?;
    let inputs = if inputs_value.is_empty() {
        Vec::new()
    } else {
        let entries: Vec<_> = inputs_value.split(';').collect();
        if entries.len() > MAX_LIST_ITEMS {
            return Err(CodecError::TooManyItems("inputs"));
        }
        let mut previous = None;
        entries
            .into_iter()
            .map(|entry| {
                let (input, channels) =
                    entry
                        .split_once('~')
                        .ok_or_else(|| CodecError::InvalidField {
                            field: "inputs",
                            value: inputs_value.clone(),
                        })?;
                let input = input
                    .parse::<u128>()
                    .ok()
                    .and_then(core::num::NonZeroU128::new)
                    .map(WireInputId::new)
                    .ok_or_else(|| CodecError::InvalidField {
                        field: "inputs",
                        value: inputs_value.clone(),
                    })?;
                let channels = decode_meter_channels(channels, "inputs")?;
                if channels.len() != master.len() || previous.is_some_and(|id| input.get() <= id) {
                    return Err(CodecError::InvalidField {
                        field: "inputs",
                        value: inputs_value.clone(),
                    });
                }
                previous = Some(input.get());
                Ok(InputAudioMeters { input, channels })
            })
            .collect::<Result<Vec<_>, _>>()?
    };
    let monitor = decode_monitor_meters(&fields.required("monitor")?, master.len())?;
    let aux = decode_aux_meters(&fields.required("aux")?, master.len())?;
    Ok(AudioMetersMessage {
        aux,
        server,
        sequence,
        frame,
        start_sample,
        end_sample,
        master,
        inputs,
        monitor,
        dynamics: super::audio_mixer::decode_dynamics(&fields.required("dynamics")?)?,
        loudness: super::audio_mixer::decode_loudness(&fields.required("loudness")?)?,
    })
}

/// The `audio_meters` `aux` field: empty, or `<bus>~<channels>` entries in
/// ascending bus order joined by `;`, each with Master's channel count.
fn decode_aux_meters(
    value: &str,
    master_channels: usize,
) -> Result<Vec<crate::AuxBusMeters>, CodecError> {
    if value.is_empty() {
        return Ok(Vec::new());
    }
    let entries: Vec<&str> = value.split(';').collect();
    if entries.len() > fm_types::audio_bus::AUX_BUS_COUNT {
        return Err(CodecError::TooManyItems("aux"));
    }
    let mut previous: Option<fm_types::audio_bus::AuxBusNumber> = None;
    entries
        .into_iter()
        .map(|entry| {
            let invalid = || CodecError::InvalidField {
                field: "aux",
                value: entry.to_owned(),
            };
            let (bus, meters) = entry.split_once('~').ok_or_else(invalid)?;
            let bus = match bus.chars().next() {
                Some(letter) if bus.len() == 1 => {
                    fm_types::audio_bus::AuxBusNumber::from_letter(letter)
                }
                _ => None,
            }
            .ok_or_else(invalid)?;
            if previous.is_some_and(|previous| bus.index() <= previous.index()) {
                return Err(invalid());
            }
            previous = Some(bus);
            let channels = decode_meter_channels(meters, "aux")?;
            if channels.len() != master_channels {
                return Err(invalid());
            }
            Ok(crate::AuxBusMeters { bus, channels })
        })
        .collect()
}

/// The `audio_meters` `monitor` field: `-`, or
/// `<master|solo>~<output>~<channels>` with Master's channel count.
fn decode_monitor_meters(
    monitor_value: &str,
    channel_count: usize,
) -> Result<Option<crate::AudioMonitorMeters>, CodecError> {
    if monitor_value == "-" {
        return Ok(None);
    }
    let invalid = || CodecError::InvalidField {
        field: "monitor",
        value: monitor_value.to_owned(),
    };
    let mut parts = monitor_value.splitn(3, '~');
    let (Some(source), Some(output), Some(channels)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid());
    };
    let solo = match source {
        "master" => false,
        "solo" => true,
        _ => return Err(invalid()),
    };
    let output = crate::AudioMonitorOutputState::from_token(output).ok_or_else(invalid)?;
    let channels = decode_meter_channels(channels, "monitor")?;
    if channels.len() != channel_count {
        return Err(invalid());
    }
    Ok(Some(crate::AudioMonitorMeters {
        solo,
        output,
        channels,
    }))
}

fn decode_meter_channels(
    value: &str,
    field: &'static str,
) -> Result<Vec<AudioMeterChannel>, CodecError> {
    let channels: Vec<_> = value.split(',').collect();
    if value.is_empty() || channels.len() > MAX_AUDIO_METER_CHANNELS {
        return Err(CodecError::InvalidField {
            field,
            value: value.to_owned(),
        });
    }
    channels
        .into_iter()
        .map(|channel| {
            let (peak, rms) = channel
                .split_once(':')
                .ok_or_else(|| CodecError::InvalidField {
                    field,
                    value: value.to_owned(),
                })?;
            let peak_millionths = peak.parse().map_err(|_| CodecError::InvalidField {
                field,
                value: value.to_owned(),
            })?;
            let rms_millionths = rms.parse().map_err(|_| CodecError::InvalidField {
                field,
                value: value.to_owned(),
            })?;
            let channel = AudioMeterChannel {
                peak_millionths,
                rms_millionths,
            };
            if !channel.is_valid() {
                return Err(CodecError::InvalidField {
                    field,
                    value: value.to_owned(),
                });
            }
            Ok(channel)
        })
        .collect()
}

fn decode_capability_report(fields: &mut Fields) -> Result<CapabilityReportMessage, CodecError> {
    Ok(CapabilityReportMessage {
        server: decode_server_identity(fields)?,
        revision: fields.parse_required("revision")?,
        summary: decode_capability_summary(fields)?,
    })
}

fn decode_capability_summary(fields: &mut Fields) -> Result<CapabilityReportSummary, CodecError> {
    let summary = CapabilityReportSummary {
        digest: fields.required("capability_digest")?,
        total: fields.parse_required("capability_total")?,
        available: fields.parse_required("capability_available")?,
        degraded: fields.parse_required("capability_degraded")?,
        unavailable: fields.parse_required("capability_unavailable")?,
    };
    let classified = summary
        .available
        .checked_add(summary.degraded)
        .and_then(|value| value.checked_add(summary.unavailable));
    if classified != Some(summary.total) {
        return Err(CodecError::InvalidField {
            field: "capability_total",
            value: summary.total.to_string(),
        });
    }
    Ok(summary)
}

fn decode_health_alert_request(
    fields: &mut Fields,
) -> Result<crate::HealthAlertRequest, CodecError> {
    let protocol = fields.required("protocol")?;
    let request_id = fields.required("request_id")?;
    validate_request_id(&request_id)?;
    let rule = fields.required("rule")?;
    let action = fields.required("action")?;
    let duration_ms = fields.canonical_optional("duration_ms")?;
    Ok(crate::HealthAlertRequest {
        protocol: parse_version(&protocol).ok_or(CodecError::InvalidField {
            field: "protocol",
            value: protocol,
        })?,
        request_id,
        rule: crate::HealthAlertRule::from_token(&rule).ok_or(CodecError::InvalidField {
            field: "rule",
            value: rule,
        })?,
        action: crate::HealthAlertAction::from_parts(&action, duration_ms).ok_or(
            CodecError::InvalidField {
                field: "action",
                value: action,
            },
        )?,
    })
}

fn parse_bundle_flag(field: &'static str, value: &str) -> Result<bool, CodecError> {
    match value {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(CodecError::InvalidField {
            field,
            value: value.to_owned(),
        }),
    }
}

fn decode_bundle_component(field: &'static str, value: &str) -> Result<String, CodecError> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let Some(hex) = bytes.get(index + 1..index + 3) else {
                return Err(CodecError::InvalidField {
                    field,
                    value: value.to_owned(),
                });
            };
            let high = (hex[0] as char)
                .to_digit(16)
                .ok_or_else(|| CodecError::InvalidField {
                    field,
                    value: value.to_owned(),
                })?;
            let low = (hex[1] as char)
                .to_digit(16)
                .ok_or_else(|| CodecError::InvalidField {
                    field,
                    value: value.to_owned(),
                })?;
            decoded.push(u8::try_from((high << 4) | low).unwrap_or_default());
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).map_err(|_| CodecError::InvalidUtf8)
}

fn decode_bundle_path(fields: &mut Fields, field: &'static str) -> Result<String, CodecError> {
    let value = fields.required(field)?;
    super::validate_project_bundle_path(field, &value)?;
    Ok(value)
}

fn decode_bundle_path_list(
    fields: &mut Fields,
    field: &'static str,
    maximum: usize,
) -> Result<Vec<String>, CodecError> {
    let value = fields.required(field)?;
    if value.is_empty() {
        return Ok(Vec::new());
    }
    let parts = value.split(';').collect::<Vec<_>>();
    if parts.len() > maximum {
        return Err(CodecError::TooManyItems(field));
    }
    parts
        .into_iter()
        .map(|part| {
            let path = decode_bundle_component(field, part)?;
            super::validate_project_bundle_path(field, &path)?;
            Ok(path)
        })
        .collect()
}

fn decode_project_switch_request(
    fields: &mut Fields,
) -> Result<crate::ProjectSwitchRequest, CodecError> {
    let protocol = fields.required("protocol")?;
    let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
        field: "protocol",
        value: protocol,
    })?;
    let request_id = fields.required("request_id")?;
    validate_request_id(&request_id)?;
    let operation = fields.required("operation")?;
    let operation = match operation.as_str() {
        "reload" => crate::ProjectSwitchOperation::Reload,
        "restore" => crate::ProjectSwitchOperation::Restore,
        "open" => {
            let bundle = fields.required("bundle")?;
            super::validate_project_bundle_path("bundle", &bundle)?;
            crate::ProjectSwitchOperation::Open { bundle }
        }
        _ => {
            return Err(CodecError::InvalidField {
                field: "operation",
                value: operation,
            });
        }
    };
    Ok(crate::ProjectSwitchRequest {
        protocol,
        request_id,
        operation,
    })
}

fn decode_project_switch_response(
    fields: &mut Fields,
) -> Result<crate::ProjectSwitchResponse, CodecError> {
    let protocol = fields.required("protocol")?;
    let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
        field: "protocol",
        value: protocol,
    })?;
    let request_id = fields.required("request_id")?;
    validate_request_id(&request_id)?;
    let token = fields.required("operation")?;
    let kind = crate::ProjectSwitchKind::from_token(&token).ok_or(CodecError::InvalidField {
        field: "operation",
        value: token,
    })?;
    let target_bundle = decode_bundle_path(fields, "target_bundle")?;
    let target_identity = decode_server_identity(fields)?;
    let target_revision = fields.canonical_required("target_revision")?;
    Ok(crate::ProjectSwitchResponse {
        protocol,
        request_id,
        kind,
        target_bundle,
        target_identity,
        target_revision,
    })
}

fn decode_project_bundle_request(
    fields: &mut Fields,
) -> Result<crate::ProjectBundleRequest, CodecError> {
    let protocol = fields.required("protocol")?;
    let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
        field: "protocol",
        value: protocol,
    })?;
    let request_id = fields.required("request_id")?;
    validate_request_id(&request_id)?;
    let token = fields.required("operation")?;
    let operation = match token.as_str() {
        "export" => crate::ProjectBundleOperation::Export {
            source: decode_bundle_path(fields, "source")?,
            destination: decode_bundle_path(fields, "destination")?,
        },
        "template" => crate::ProjectBundleOperation::Template {
            template: decode_bundle_path(fields, "template")?,
            destination: decode_bundle_path(fields, "destination")?,
            name: fields.required("name")?,
        },
        "append" => crate::ProjectBundleOperation::Append {
            target: decode_bundle_path(fields, "target")?,
            source: decode_bundle_path(fields, "source")?,
        },
        "relink" => {
            let path = decode_bundle_path(fields, "path")?;
            let search =
                decode_bundle_path_list(fields, "search", crate::MAX_PROJECT_BUNDLE_SEARCH_DIRS)?;
            let flag = fields.required("apply")?;
            let apply = parse_bundle_flag("apply", &flag)?;
            crate::ProjectBundleOperation::Relink {
                path,
                search,
                apply,
            }
        }
        "recent_list" => crate::ProjectBundleOperation::RecentList {
            file: decode_bundle_path(fields, "file")?,
        },
        "recent_add" => {
            let file = decode_bundle_path(fields, "file")?;
            let project = decode_bundle_path(fields, "project")?;
            let capacity = fields.canonical_u32("capacity")?;
            if !(1..=crate::MAX_PROJECT_BUNDLE_RECENT_CAPACITY).contains(&capacity) {
                return Err(CodecError::InvalidField {
                    field: "capacity",
                    value: capacity.to_string(),
                });
            }
            crate::ProjectBundleOperation::RecentAdd {
                file,
                project,
                capacity,
            }
        }
        "recent_remove" => crate::ProjectBundleOperation::RecentRemove {
            file: decode_bundle_path(fields, "file")?,
            project: decode_bundle_path(fields, "project")?,
        },
        "recent_prune" => crate::ProjectBundleOperation::RecentPrune {
            file: decode_bundle_path(fields, "file")?,
        },
        _ => {
            return Err(CodecError::InvalidField {
                field: "operation",
                value: token,
            });
        }
    };
    Ok(crate::ProjectBundleRequest {
        protocol,
        request_id,
        operation,
    })
}

#[allow(clippy::too_many_lines)] // one arm per project bundle outcome
fn decode_project_bundle_response(
    fields: &mut Fields,
) -> Result<crate::ProjectBundleResponse, CodecError> {
    let protocol = fields.required("protocol")?;
    let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
        field: "protocol",
        value: protocol,
    })?;
    let request_id = fields.required("request_id")?;
    validate_request_id(&request_id)?;
    let outcome = fields.required("outcome")?;
    let outcome = match outcome.as_str() {
        "exported" => crate::ProjectBundleOutcome::Exported {
            project_id: fields.required("project_id")?,
            name: fields.required("name")?,
            assets: fields.canonical_u32("assets")?,
            bytes: fields.canonical_required("bytes")?,
        },
        "appended" => crate::ProjectBundleOutcome::Appended {
            inputs: fields.canonical_u32("inputs")?,
            scenes: fields.canonical_u32("scenes")?,
            audio_buses: fields.canonical_u32("audio_buses")?,
            outputs: fields.canonical_u32("outputs")?,
            stream_targets: fields.canonical_u32("stream_targets")?,
            assets: fields.canonical_u32("assets")?,
            renamed: fields.canonical_u32("renamed")?,
            skipped: fields.canonical_u32("skipped")?,
        },
        "relinked" => {
            let resolved = fields.canonical_u32("resolved")?;
            let unresolved = fields.canonical_u32("unresolved")?;
            let relinked = fields.canonical_u32("relinked")?;
            let imported_bytes = fields.canonical_required("imported_bytes")?;
            let flag = fields.required("applied")?;
            let applied = parse_bundle_flag("applied", &flag)?;
            crate::ProjectBundleOutcome::Relinked {
                resolved,
                unresolved,
                relinked,
                imported_bytes,
                applied,
            }
        }
        "recent" => {
            let capacity = fields.canonical_u32("capacity")?;
            let total = fields.canonical_u32("total")?;
            let flag = fields.required("truncated")?;
            let truncated = parse_bundle_flag("truncated", &flag)?;
            let raw_entries = fields.required("entries")?;
            let entries = if raw_entries.is_empty() {
                Vec::new()
            } else {
                let parts = raw_entries.split(';').collect::<Vec<_>>();
                if parts.len() > crate::MAX_PROJECT_BUNDLE_RECENT_ENTRIES {
                    return Err(CodecError::TooManyItems("entries"));
                }
                let mut entries = Vec::with_capacity(parts.len());
                for part in parts {
                    let fields: Vec<&str> = part.split('~').collect();
                    let [path, name, opened, state] = fields.as_slice() else {
                        return Err(CodecError::InvalidField {
                            field: "entries",
                            value: part.to_owned(),
                        });
                    };
                    let path = decode_bundle_component("entries", path)?;
                    let name = decode_bundle_component("entries", name)?;
                    let opened_at_unix_ms =
                        opened
                            .parse::<u64>()
                            .map_err(|_| CodecError::InvalidField {
                                field: "entries",
                                value: part.to_owned(),
                            })?;
                    let state = crate::ProjectBundleRecentState::from_token(state).ok_or(
                        CodecError::InvalidField {
                            field: "entries",
                            value: part.to_owned(),
                        },
                    )?;
                    entries.push(crate::ProjectBundleRecentEntry {
                        path,
                        name,
                        opened_at_unix_ms,
                        state,
                    });
                }
                entries
            };
            let raw_removed = fields.required("removed")?;
            let removed_total = fields.canonical_u32("removed_total")?;
            let removed = if raw_removed.is_empty() {
                Vec::new()
            } else {
                let parts = raw_removed.split(';').collect::<Vec<_>>();
                if parts.len() > crate::MAX_PROJECT_BUNDLE_RECENT_ENTRIES {
                    return Err(CodecError::TooManyItems("removed"));
                }
                parts
                    .into_iter()
                    .map(|part| decode_bundle_component("removed", part))
                    .collect::<Result<Vec<_>, _>>()?
            };
            crate::ProjectBundleOutcome::Recent {
                capacity,
                total,
                truncated,
                entries,
                removed,
                removed_total,
            }
        }
        _ => {
            return Err(CodecError::InvalidField {
                field: "outcome",
                value: outcome,
            });
        }
    };
    Ok(crate::ProjectBundleResponse {
        protocol,
        request_id,
        outcome,
    })
}

fn decode_project_recovery_status(
    fields: &mut Fields,
) -> Result<crate::ProjectRecoveryStatusMessage, CodecError> {
    Ok(crate::ProjectRecoveryStatusMessage {
        server: decode_server_identity(fields)?,
        autosave_interval_seconds: fields.canonical_u32("autosave_interval_seconds")?,
        autosave_generations: fields.canonical_u32("autosave_generations")?,
        latest_autosave_generation: fields.canonical_optional("latest_autosave_generation")?,
        startup_recovered_generation: fields.canonical_optional("startup_recovered_generation")?,
        startup_recovered_revision: fields.canonical_optional("startup_recovered_revision")?,
        startup_rejected_generations: fields.canonical_u32("startup_rejected_generations")?,
    })
}

fn decode_diagnostics_request(fields: &mut Fields) -> Result<DiagnosticsRequest, CodecError> {
    let protocol = fields.required("protocol")?;
    let request_id = fields.required("request_id")?;
    validate_request_id(&request_id)?;
    Ok(DiagnosticsRequest {
        protocol: parse_version(&protocol).ok_or(CodecError::InvalidField {
            field: "protocol",
            value: protocol,
        })?,
        request_id,
    })
}

fn decode_diagnostics_response(fields: &mut Fields) -> Result<DiagnosticsResponse, CodecError> {
    let protocol = fields.required("protocol")?;
    let request_id = fields.required("request_id")?;
    validate_request_id(&request_id)?;
    Ok(DiagnosticsResponse {
        protocol: parse_version(&protocol).ok_or(CodecError::InvalidField {
            field: "protocol",
            value: protocol,
        })?,
        request_id,
        engine: decode_identity(fields)?,
        current_revision: fields.parse_required("current_revision")?,
        oldest_retained_revision: fields.parse_optional("oldest_retained_revision")?,
        newest_retained_revision: fields.parse_optional("newest_retained_revision")?,
        subscriber_count: fields.parse_required("subscriber_count")?,
        retained_events_limit: fields.parse_required("retained_events_limit")?,
        subscriber_limit: fields.parse_required("subscriber_limit")?,
        subscriber_queue_limit: fields.parse_required("subscriber_queue_limit")?,
        source_sync: super::source_sync::decode_samples(
            "source_sync",
            &fields.required("source_sync")?,
        )?,
        health: decode_health(fields)?,
        production_clocks: crate::production_clock::decode_statuses(
            &fields.required("production_clocks")?,
        )?,
    })
}

fn decode_health(fields: &mut Fields) -> Result<crate::DaemonHealth, CodecError> {
    super::health::decode(super::health::HealthFields {
        uptime_ms: fields.required("uptime_ms")?,
        cpu_permille: fields.optional("cpu_permille"),
        gpu_permille: fields.optional("gpu_permille"),
        alerts: fields.required("alerts")?,
        notifications: fields.required("notifications")?,
        silences: fields.required("silences")?,
    })
}

fn decode_clock_control_request(
    fields: &mut Fields,
) -> Result<crate::ClockControlRequest, CodecError> {
    let protocol = fields.required("protocol")?;
    let request_id = fields.required("request_id")?;
    validate_request_id(&request_id)?;
    let name = fields.required("name")?;
    if !crate::clock_name_is_valid(&name) {
        return Err(CodecError::InvalidField {
            field: "name",
            value: name,
        });
    }
    let operation = fields.required("operation")?;
    let value_ns = fields
        .optional("value_ns")
        .map(|value| {
            let digits = value.strip_prefix('-').unwrap_or(&value);
            let canonical = !digits.is_empty()
                && (digits == "0" || !digits.starts_with('0'))
                && digits.bytes().all(|byte| byte.is_ascii_digit())
                && value != "-0";
            if canonical {
                value.parse::<i64>().map_err(|_| CodecError::InvalidField {
                    field: "value_ns",
                    value,
                })
            } else {
                Err(CodecError::InvalidField {
                    field: "value_ns",
                    value,
                })
            }
        })
        .transpose()?;
    let operation = crate::ClockControlOperation::from_parts(&operation, value_ns).ok_or(
        CodecError::InvalidField {
            field: "operation",
            value: operation,
        },
    )?;
    Ok(crate::ClockControlRequest {
        protocol: parse_version(&protocol).ok_or(CodecError::InvalidField {
            field: "protocol",
            value: protocol,
        })?,
        request_id,
        name,
        operation,
    })
}

fn decode_ptz_presets_request(fields: &mut Fields) -> Result<crate::PtzPresetsRequest, CodecError> {
    let protocol = fields.required("protocol")?;
    let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
        field: "protocol",
        value: protocol,
    })?;
    let request_id = fields.required("request_id")?;
    validate_request_id(&request_id)?;
    Ok(crate::PtzPresetsRequest {
        protocol,
        request_id,
    })
}

fn decode_ptz_presets_response(
    fields: &mut Fields,
) -> Result<crate::PtzPresetsResponse, CodecError> {
    let protocol = fields.required("protocol")?;
    let protocol = parse_version(&protocol).ok_or(CodecError::InvalidField {
        field: "protocol",
        value: protocol,
    })?;
    let request_id = fields.required("request_id")?;
    validate_request_id(&request_id)?;
    let presets = crate::decode_presets(&fields.required("presets")?)?;
    Ok(crate::PtzPresetsResponse {
        protocol,
        request_id,
        presets,
    })
}

fn decode_clock_control_response(
    fields: &mut Fields,
) -> Result<crate::ClockControlResponse, CodecError> {
    let protocol = fields.required("protocol")?;
    let request_id = fields.required("request_id")?;
    validate_request_id(&request_id)?;
    let name = fields.required("name")?;
    if !crate::clock_name_is_valid(&name) {
        return Err(CodecError::InvalidField {
            field: "name",
            value: name,
        });
    }
    let accepted = fields.boolean("accepted")?;
    let error = fields.optional("error");
    if accepted && error.is_some() {
        return Err(CodecError::InvalidField {
            field: "error",
            value: "an accepted response cannot carry an error".to_owned(),
        });
    }
    let reading = match fields.optional("reading") {
        Some(value) => {
            let mut readings = crate::production_clock::decode_statuses(&value)?;
            if readings.len() > 1 {
                return Err(CodecError::TooManyItems("reading"));
            }
            readings.pop()
        }
        None => None,
    };
    Ok(crate::ClockControlResponse {
        protocol: parse_version(&protocol).ok_or(CodecError::InvalidField {
            field: "protocol",
            value: protocol,
        })?,
        request_id,
        name,
        accepted,
        error,
        reading,
    })
}

fn decode_error_message(fields: &mut Fields) -> Result<ErrorMessage, CodecError> {
    Ok(ErrorMessage {
        request_id: fields.optional("request_id"),
        current_revision: fields.parse_optional("current_revision")?,
        error: decode_structured_error(fields)?,
    })
}

fn decode_structured_error(fields: &mut Fields) -> Result<StructuredError, CodecError> {
    let error = StructuredError {
        code: fields.required("code")?,
        message: fields.required("message")?,
        fields: parse_field_issues(&fields.required("fields")?)?,
        retryable: fields.boolean("retryable")?,
    };
    if error.code.is_empty()
        || error.code.bytes().any(|byte| {
            !(byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'_' | b'-' | b'.'))
        })
    {
        return Err(CodecError::InvalidField {
            field: "code",
            value: error.code,
        });
    }
    Ok(error)
}

fn parse_snapshot_reason(value: &str) -> Option<SnapshotReason> {
    match value {
        "no_cursor" => Some(SnapshotReason::NoCursor),
        "identity_changed" => Some(SnapshotReason::IdentityChanged),
        "cursor_ahead" => Some(SnapshotReason::CursorAhead),
        "history_unavailable" => Some(SnapshotReason::HistoryUnavailable),
        _ => None,
    }
}

fn parse_failure_disposition(value: &str) -> Option<RuntimeFailureDisposition> {
    match value {
        "rolled_back" => Some(RuntimeFailureDisposition::RolledBack),
        "retained_for_retry" => Some(RuntimeFailureDisposition::RetainedForRetry),
        "fallback_realized" => Some(RuntimeFailureDisposition::FallbackRealized),
        _ => None,
    }
}
