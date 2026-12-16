//! The Outputs panel's two independent multiview editors (SW-011, Protocol
//! 2.182). Definitions are validated and persisted by the daemon; this panel
//! reads the replicated state and sends one set or clear request per click.

use egui::{RichText, Ui};
use fm_protocol::{
    WireInputId, WireMultiviewConfidence, WireMultiviewDefinition, WireMultiviewOverlays,
    WireMultiviewSlot, WireMultiviewSource,
};
use fm_ui_model::i18n::{Arg, Msg};

use crate::l10n::Locale;
use crate::theme::{muted_color, section_label};
use crate::{StudioIntent, StudioUiState};

#[derive(Clone, Debug, Eq, PartialEq)]
struct MultiviewDraft {
    name: String,
    columns: u8,
    rows: u8,
    sources: String,
    confidence: String,
    overlays: WireMultiviewOverlays,
    local_error: Option<&'static str>,
}

impl Default for MultiviewDraft {
    fn default() -> Self {
        Self {
            name: String::new(),
            columns: 2,
            rows: 2,
            sources: "program,preview".into(),
            confidence: "none".into(),
            overlays: WireMultiviewOverlays::NONE,
            local_error: None,
        }
    }
}

/// Local drafts for the two multiview slots and the last server state they
/// were loaded from.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct MultiviewEditor {
    drafts: [MultiviewDraft; 2],
    seen: Vec<WireMultiviewSlot>,
}

impl MultiviewEditor {
    fn sync(&mut self, state: &StudioUiState) {
        if self.seen == state.multiviews {
            return;
        }
        self.seen.clone_from(&state.multiviews);
        for slot in 1..=2 {
            let index = usize::from(slot - 1);
            if let Some(configured) = state.multiviews.iter().find(|entry| entry.slot == slot) {
                let definition = &configured.definition;
                self.drafts[index] = MultiviewDraft {
                    name: definition.name.clone(),
                    columns: definition.columns,
                    rows: definition.rows,
                    sources: definition
                        .sources
                        .iter()
                        .map(|source| match source {
                            WireMultiviewSource::Program => "program".to_owned(),
                            WireMultiviewSource::Preview => "preview".to_owned(),
                            WireMultiviewSource::Input(input) => format!("input:{input}"),
                            WireMultiviewSource::Mix(mix) => format!("mix:{mix}"),
                        })
                        .collect::<Vec<_>>()
                        .join(","),
                    confidence: match definition.confidence {
                        WireMultiviewConfidence::None => "none".to_owned(),
                        WireMultiviewConfidence::InputsOnly => "inputs_only".to_owned(),
                        WireMultiviewConfidence::SingleInput(input) => {
                            format!("single_input:{input}")
                        }
                    },
                    overlays: definition.overlays,
                    local_error: None,
                };
            } else if self.drafts[index].name.is_empty() {
                self.drafts[index].name = format!("Multiview {slot}");
            }
        }
    }
}

fn parse_source(value: &str) -> Option<WireMultiviewSource> {
    match value.trim() {
        "program" => Some(WireMultiviewSource::Program),
        "preview" => Some(WireMultiviewSource::Preview),
        value => {
            if let Some(input) = value.strip_prefix("input:") {
                return input
                    .parse::<core::num::NonZeroU128>()
                    .ok()
                    .map(|input| WireMultiviewSource::Input(WireInputId::new(input)));
            }
            if let Some(mix) = value.strip_prefix("mix:") {
                return mix
                    .parse::<u8>()
                    .ok()
                    .filter(|mix| (1..=16).contains(mix))
                    .map(WireMultiviewSource::Mix);
            }
            None
        }
    }
}

fn parse_sources(value: &str) -> Option<Vec<WireMultiviewSource>> {
    let sources: Option<Vec<_>> = value
        .split(',')
        .filter(|token| !token.trim().is_empty())
        .map(parse_source)
        .collect();
    let sources = sources?;
    (!sources.is_empty()).then_some(sources)
}

fn parse_confidence(value: &str) -> Option<WireMultiviewConfidence> {
    match value.trim() {
        "none" => Some(WireMultiviewConfidence::None),
        "inputs_only" => Some(WireMultiviewConfidence::InputsOnly),
        value => value
            .strip_prefix("single_input:")
            .and_then(|input| input.parse::<core::num::NonZeroU128>().ok())
            .map(|input| WireMultiviewConfidence::SingleInput(WireInputId::new(input))),
    }
}

fn source_summary(source: WireMultiviewSource) -> String {
    match source {
        WireMultiviewSource::Program => "program".to_owned(),
        WireMultiviewSource::Preview => "preview".to_owned(),
        WireMultiviewSource::Input(input) => format!("input:{input}"),
        WireMultiviewSource::Mix(mix) => format!("mix:{mix}"),
    }
}

fn confidence_summary(confidence: WireMultiviewConfidence) -> String {
    match confidence {
        WireMultiviewConfidence::None => "none".to_owned(),
        WireMultiviewConfidence::InputsOnly => "inputs_only".to_owned(),
        WireMultiviewConfidence::SingleInput(input) => format!("single_input:{input}"),
    }
}

fn overlays_summary(overlays: WireMultiviewOverlays) -> String {
    let mut parts = Vec::new();
    if overlays.labels {
        parts.push("labels");
    }
    if overlays.tally {
        parts.push("tally");
    }
    if overlays.clocks {
        parts.push("clocks");
    }
    if overlays.meters {
        parts.push("meters");
    }
    if parts.is_empty() {
        "none".to_owned()
    } else {
        parts.join(",")
    }
}

fn summary_line(l: Locale, slot: &WireMultiviewSlot) -> String {
    let definition = &slot.definition;
    l.format(
        Msg::MultiviewConfigured,
        &[
            ("slot", Arg::Count(u64::from(slot.slot))),
            ("name", Arg::Str(&definition.name)),
            ("columns", Arg::Count(u64::from(definition.columns))),
            ("rows", Arg::Count(u64::from(definition.rows))),
            (
                "sources",
                Arg::Str(
                    &definition
                        .sources
                        .iter()
                        .map(|source| source_summary(*source))
                        .collect::<Vec<_>>()
                        .join(","),
                ),
            ),
            (
                "confidence",
                Arg::Str(&confidence_summary(definition.confidence)),
            ),
            ("overlays", Arg::Str(&overlays_summary(definition.overlays))),
        ],
    )
}

#[allow(clippy::too_many_lines)] // two independent slot editors
pub(crate) fn draw_multiviews(
    ui: &mut Ui,
    l: Locale,
    state: &StudioUiState,
    editor: &mut MultiviewEditor,
    intents: &mut Vec<StudioIntent>,
) {
    editor.sync(state);
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(section_label(l.text(Msg::MultiviewSection)));
        if ui
            .add_enabled(
                !state.multiview_pending,
                egui::Button::new(l.text(Msg::MultiviewRefresh)),
            )
            .clicked()
        {
            intents.push(StudioIntent::RequestMultiviewState);
        }
        if state.multiview_pending {
            ui.label(
                RichText::new(l.text(Msg::MultiviewPending))
                    .small()
                    .color(muted_color()),
            );
        }
    });
    if let Some(error) = &state.multiview_error {
        ui.label(
            RichText::new(l.format(Msg::MultiviewError, &[("error", Arg::Str(error))]))
                .small()
                .color(crate::theme::AMBER),
        );
    }
    for slot in 1..=2_u8 {
        let index = usize::from(slot - 1);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(
                    l.format(Msg::MultiviewSlot, &[("slot", Arg::Count(u64::from(slot)))]),
                )
                .strong(),
            );
            if let Some(configured) = state.multiviews.iter().find(|entry| entry.slot == slot) {
                ui.label(RichText::new(summary_line(l, configured)).small());
                if ui
                    .add_enabled(
                        !state.multiview_pending && state.can_edit_project,
                        egui::Button::new(l.text(Msg::MultiviewClear)),
                    )
                    .clicked()
                {
                    intents.push(StudioIntent::ClearMultiview { slot });
                }
            } else {
                ui.label(
                    RichText::new(l.text(Msg::MultiviewNone))
                        .small()
                        .color(muted_color()),
                );
            }
        });
        let draft = &mut editor.drafts[index];
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut draft.name)
                    .desired_width(110.0)
                    .hint_text(l.text(Msg::MultiviewNameHint)),
            );
            ui.label(RichText::new(l.text(Msg::MultiviewColumns)).small());
            ui.add(egui::DragValue::new(&mut draft.columns).range(1..=4));
            ui.label(RichText::new(l.text(Msg::MultiviewRows)).small());
            ui.add(egui::DragValue::new(&mut draft.rows).range(1..=4));
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut draft.sources)
                    .desired_width(220.0)
                    .hint_text(l.text(Msg::MultiviewSourcesHint)),
            );
            ui.add(
                egui::TextEdit::singleline(&mut draft.confidence)
                    .desired_width(120.0)
                    .hint_text(l.text(Msg::MultiviewConfidenceHint)),
            );
        });
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut draft.overlays.labels, l.text(Msg::MultiviewLabels));
            ui.checkbox(&mut draft.overlays.tally, l.text(Msg::MultiviewTally));
            ui.checkbox(&mut draft.overlays.clocks, l.text(Msg::MultiviewClocks));
            ui.checkbox(&mut draft.overlays.meters, l.text(Msg::MultiviewMeters));
            if let Some(error) = draft.local_error {
                ui.label(RichText::new(error).small().color(crate::theme::AMBER));
            }
        });
        if ui
            .add_enabled(
                !state.multiview_pending,
                egui::Button::new(l.text(Msg::MultiviewSet)),
            )
            .clicked()
        {
            let sources = parse_sources(&draft.sources);
            let confidence = parse_confidence(&draft.confidence);
            match (sources, confidence) {
                (Some(sources), Some(confidence)) if !draft.name.trim().is_empty() => {
                    draft.local_error = None;
                    intents.push(StudioIntent::SetMultiview {
                        slot,
                        definition: WireMultiviewDefinition {
                            name: draft.name.trim().to_owned(),
                            columns: draft.columns,
                            rows: draft.rows,
                            sources,
                            confidence,
                            overlays: draft.overlays,
                        },
                    });
                }
                (None, _) => draft.local_error = Some("Invalid multiview sources"),
                (_, None) => draft.local_error = Some("Invalid multiview confidence"),
                _ => draft.local_error = Some("Enter a multiview name"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiview_source_and_confidence_tokens_parse_and_summarize() {
        assert_eq!(
            parse_sources("program, preview,input:7,mix:2").unwrap(),
            vec![
                WireMultiviewSource::Program,
                WireMultiviewSource::Preview,
                WireMultiviewSource::Input(WireInputId::new(
                    core::num::NonZeroU128::new(7).unwrap()
                )),
                WireMultiviewSource::Mix(2),
            ]
        );
        assert!(parse_sources("program,nope").is_none());
        assert!(parse_sources("mix:0").is_none());
        assert_eq!(
            parse_confidence("inputs_only"),
            Some(WireMultiviewConfidence::InputsOnly)
        );
        assert_eq!(
            parse_confidence("single_input:9"),
            Some(WireMultiviewConfidence::SingleInput(WireInputId::new(
                core::num::NonZeroU128::new(9).unwrap()
            )))
        );
        assert!(parse_confidence("nope").is_none());
        assert_eq!(
            overlays_summary(WireMultiviewOverlays {
                labels: true,
                tally: false,
                clocks: true,
                meters: false,
            }),
            "labels,clocks"
        );
    }

    #[test]
    fn editor_loads_configured_slots_into_drafts() {
        let mut state = StudioUiState::new(crate::StudioConnectionStatus::Ready);
        state.multiviews.push(WireMultiviewSlot {
            slot: 1,
            definition: WireMultiviewDefinition {
                name: "Studio A".into(),
                columns: 2,
                rows: 2,
                sources: vec![
                    WireMultiviewSource::Program,
                    WireMultiviewSource::Input(WireInputId::new(
                        core::num::NonZeroU128::new(7).unwrap(),
                    )),
                ],
                confidence: WireMultiviewConfidence::InputsOnly,
                overlays: WireMultiviewOverlays {
                    labels: true,
                    tally: true,
                    clocks: false,
                    meters: false,
                },
            },
        });
        let mut editor = MultiviewEditor::default();
        editor.sync(&state);
        assert_eq!(editor.drafts[0].name, "Studio A");
        assert_eq!(editor.drafts[0].sources, "program,input:7");
        assert_eq!(editor.drafts[0].confidence, "inputs_only");
        assert!(editor.drafts[0].overlays.labels);
        assert_eq!(editor.drafts[1].name, "Multiview 2");
    }
}
