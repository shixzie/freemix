//! Multiview editor drafts, token parsing, validation, and summary helpers
//! (SW-011, Protocols 2.182, 2.184, 2.185, and 2.186).
//!
//! The Outputs panel edits two independent multiview slots as compact text
//! tokens and one-line summaries. The pure editor drafts, token parsing,
//! definition construction, and summary wording live here so a shell can
//! render identical editors and diagnostics without a UI toolkit.

use std::time::Instant;

use fm_protocol::{
    WireInputId, WireMultiviewConfidence, WireMultiviewConfidenceDisplay, WireMultiviewDefinition,
    WireMultiviewOverlays, WireMultiviewSlot, WireMultiviewSource, WireMultiviewView,
};

use crate::i18n::{Arg, Locale, Msg};

/// One slot's editable multiview draft.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultiviewDraft {
    pub name: String,
    pub columns: u8,
    pub rows: u8,
    pub sources: String,
    pub confidence: String,
    pub confidence_display: String,
    pub overlays: WireMultiviewOverlays,
    pub meters: String,
    pub local_error: Option<&'static str>,
}

impl Default for MultiviewDraft {
    fn default() -> Self {
        Self {
            name: String::new(),
            columns: 2,
            rows: 2,
            sources: "program,preview".into(),
            confidence: "none".into(),
            confidence_display: "inline".into(),
            overlays: WireMultiviewOverlays::NONE,
            meters: String::new(),
            local_error: None,
        }
    }
}

/// Local drafts for the two multiview slots, the last server state they
/// were loaded from, and the live-frame refresh cadence.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MultiviewEditor {
    pub drafts: [MultiviewDraft; 2],
    seen: Vec<WireMultiviewSlot>,
    pub frame_requested_at: Option<Instant>,
    pub next_frame_slot: u8,
    /// Per-slot live-preview view selection (slot order).
    pub confidence_views: [bool; 2],
}

impl MultiviewEditor {
    /// Loads changed server multiview definitions into the drafts; unchanged
    /// replicated state leaves operator edits alone.
    pub fn sync(&mut self, multiviews: &[WireMultiviewSlot]) {
        if self.seen.as_slice() == multiviews {
            return;
        }
        self.seen = multiviews.to_vec();
        for slot in 1..=2 {
            let index = usize::from(slot - 1);
            if let Some(configured) = multiviews.iter().find(|entry| entry.slot == slot) {
                let definition = &configured.definition;
                self.drafts[index] = MultiviewDraft {
                    name: definition.name.clone(),
                    columns: definition.columns,
                    rows: definition.rows,
                    sources: definition
                        .sources
                        .iter()
                        .map(|source| source_summary(*source))
                        .collect::<Vec<_>>()
                        .join(","),
                    confidence: confidence_summary(definition.confidence),
                    confidence_display: match definition.confidence_display {
                        WireMultiviewConfidenceDisplay::Inline => "inline".to_owned(),
                        WireMultiviewConfidenceDisplay::Separate => "separate".to_owned(),
                    },
                    overlays: definition.overlays,
                    meters: definition
                        .audio_meters
                        .iter()
                        .map(|source| source_summary(*source))
                        .collect::<Vec<_>>()
                        .join(","),
                    local_error: None,
                };
            } else if self.drafts[index].name.is_empty() {
                self.drafts[index].name = format!("Multiview {slot}");
            }
        }
    }
}

impl MultiviewDraft {
    /// Builds the definition this draft describes and updates its meter
    /// field; on failure records the operator-facing local error.
    ///
    /// # Errors
    ///
    /// Returns the local error text and stores it in [`Self::local_error`].
    pub fn definition(&mut self) -> Result<WireMultiviewDefinition, &'static str> {
        let sources = parse_sources(&self.sources);
        let confidence = parse_confidence(&self.confidence);
        let confidence_display = parse_confidence_display(&self.confidence_display);
        let meters = parse_meters(&self.meters);
        match (sources, confidence, confidence_display, meters) {
            (Some(sources), Some(confidence), Some(confidence_display), Some(meters))
                if !self.name.trim().is_empty() =>
            {
                let audio_meters = if self.overlays.meters {
                    if meters.is_empty() {
                        sources.clone()
                    } else {
                        meters
                    }
                } else {
                    Vec::new()
                };
                self.meters = audio_meters
                    .iter()
                    .map(|source| source_summary(*source))
                    .collect::<Vec<_>>()
                    .join(",");
                self.local_error = None;
                Ok(WireMultiviewDefinition {
                    name: self.name.trim().to_owned(),
                    columns: self.columns,
                    rows: self.rows,
                    sources,
                    confidence,
                    confidence_display,
                    overlays: self.overlays,
                    audio_meters,
                })
            }
            (None, ..) => Err(self.local_error("Invalid multiview sources")),
            (_, None, ..) => Err(self.local_error("Invalid multiview confidence")),
            (_, _, None, _) => Err(self.local_error("Invalid multiview confidence display")),
            (_, _, _, None) => Err(self.local_error("Invalid multiview meters")),
            _ => Err(self.local_error("Enter a multiview name")),
        }
    }

    fn local_error(&mut self, error: &'static str) -> &'static str {
        self.local_error = Some(error);
        error
    }
}

/// Parses one source token: `program`, `preview`, `input:<id>`, or `mix:<n>`.
#[must_use]
pub fn parse_source(value: &str) -> Option<WireMultiviewSource> {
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

/// Parses a comma-separated non-empty list of source tokens.
#[must_use]
pub fn parse_sources(value: &str) -> Option<Vec<WireMultiviewSource>> {
    let sources: Option<Vec<_>> = value
        .split(',')
        .filter(|token| !token.trim().is_empty())
        .map(parse_source)
        .collect();
    let sources = sources?;
    (!sources.is_empty()).then_some(sources)
}

/// Parses a confidence token: `none`, `inputs_only`, or `single_input:<id>`.
#[must_use]
pub fn parse_confidence(value: &str) -> Option<WireMultiviewConfidence> {
    match value.trim() {
        "none" => Some(WireMultiviewConfidence::None),
        "inputs_only" => Some(WireMultiviewConfidence::InputsOnly),
        value => value
            .strip_prefix("single_input:")
            .and_then(|input| input.parse::<core::num::NonZeroU128>().ok())
            .map(|input| WireMultiviewConfidence::SingleInput(WireInputId::new(input))),
    }
}

/// Parses `inline` or `separate` confidence-display placement.
#[must_use]
pub fn parse_confidence_display(value: &str) -> Option<WireMultiviewConfidenceDisplay> {
    match value.trim() {
        "inline" => Some(WireMultiviewConfidenceDisplay::Inline),
        "separate" => Some(WireMultiviewConfidenceDisplay::Separate),
        _ => None,
    }
}

/// Parses a comma-separated meter-source list; empty and `none` mean none.
#[must_use]
pub fn parse_meters(value: &str) -> Option<Vec<WireMultiviewSource>> {
    let value = value.trim();
    if value.is_empty() || value == "none" {
        return Some(Vec::new());
    }
    value
        .split(',')
        .filter(|token| !token.trim().is_empty())
        .map(parse_source)
        .collect()
}

/// The request-id token for a routable multiview view.
#[must_use]
pub const fn view_token(view: WireMultiviewView) -> &'static str {
    match view {
        WireMultiviewView::Multiview => "multiview",
        WireMultiviewView::Confidence => "confidence",
    }
}

/// Selects the live frame view for `index`, falling back to the multiview
/// view when confidence mode is unavailable.
#[must_use]
pub fn live_view(
    multiviews: &[WireMultiviewSlot],
    editor: &MultiviewEditor,
    index: usize,
) -> WireMultiviewView {
    let confidence_available = multiviews.iter().any(|entry| {
        entry.slot == u8::try_from(index + 1).unwrap_or(1)
            && !matches!(entry.definition.confidence, WireMultiviewConfidence::None)
    });
    if editor.confidence_views[index] && confidence_available {
        WireMultiviewView::Confidence
    } else {
        WireMultiviewView::Multiview
    }
}

/// The compact token for a source.
#[must_use]
pub fn source_summary(source: WireMultiviewSource) -> String {
    match source {
        WireMultiviewSource::Program => "program".to_owned(),
        WireMultiviewSource::Preview => "preview".to_owned(),
        WireMultiviewSource::Input(input) => format!("input:{input}"),
        WireMultiviewSource::Mix(mix) => format!("mix:{mix}"),
    }
}

/// The compact token for a confidence mode.
#[must_use]
pub fn confidence_summary(confidence: WireMultiviewConfidence) -> String {
    match confidence {
        WireMultiviewConfidence::None => "none".to_owned(),
        WireMultiviewConfidence::InputsOnly => "inputs_only".to_owned(),
        WireMultiviewConfidence::SingleInput(input) => format!("single_input:{input}"),
    }
}

/// The compact comma-separated overlay token, or `none`.
#[must_use]
pub fn overlays_summary(overlays: WireMultiviewOverlays) -> String {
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

/// One configured slot's compact summary line.
#[must_use]
pub fn summary_line(l: Locale, slot: &WireMultiviewSlot) -> String {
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
            (
                "confidence_display",
                Arg::Str(match definition.confidence_display {
                    WireMultiviewConfidenceDisplay::Inline => "inline",
                    WireMultiviewConfidenceDisplay::Separate => "separate",
                }),
            ),
            ("overlays", Arg::Str(&overlays_summary(definition.overlays))),
            (
                "meters",
                Arg::Str(&if definition.audio_meters.is_empty() {
                    "-".to_owned()
                } else {
                    definition
                        .audio_meters
                        .iter()
                        .map(|source| source_summary(*source))
                        .collect::<Vec<_>>()
                        .join(",")
                }),
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::{
        WireMultiviewConfidenceDisplay, WireMultiviewDefinition, WireMultiviewOverlays,
        WireMultiviewSlot, WireMultiviewSource,
    };

    use super::*;
    use crate::i18n::Language;

    fn input(value: u128) -> WireInputId {
        WireInputId::new(NonZeroU128::new(value).unwrap())
    }

    #[test]
    fn multiview_source_and_confidence_tokens_parse_and_summarize() {
        assert_eq!(
            parse_sources("program, preview,input:7,mix:2").unwrap(),
            vec![
                WireMultiviewSource::Program,
                WireMultiviewSource::Preview,
                WireMultiviewSource::Input(input(7)),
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
            Some(WireMultiviewConfidence::SingleInput(input(9)))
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
        assert_eq!(overlays_summary(WireMultiviewOverlays::NONE), "none");
        assert_eq!(view_token(WireMultiviewView::Confidence), "confidence");
    }

    #[test]
    fn editor_loads_configured_slots_into_drafts() {
        let multiviews = vec![WireMultiviewSlot {
            slot: 1,
            definition: WireMultiviewDefinition {
                name: "Studio A".into(),
                columns: 2,
                rows: 2,
                sources: vec![
                    WireMultiviewSource::Program,
                    WireMultiviewSource::Input(input(7)),
                ],
                confidence: WireMultiviewConfidence::InputsOnly,
                confidence_display: WireMultiviewConfidenceDisplay::Separate,
                overlays: WireMultiviewOverlays {
                    labels: true,
                    tally: true,
                    clocks: false,
                    meters: false,
                },
                audio_meters: Vec::new(),
            },
        }];
        let mut editor = MultiviewEditor::default();
        editor.sync(&multiviews);
        assert_eq!(editor.drafts[0].name, "Studio A");
        assert_eq!(editor.drafts[0].sources, "program,input:7");
        assert_eq!(editor.drafts[0].confidence, "inputs_only");
        assert_eq!(editor.drafts[0].confidence_display, "separate");
        assert!(editor.drafts[0].overlays.labels);
        assert_eq!(editor.drafts[1].name, "Multiview 2");
        assert_eq!(
            live_view(&multiviews, &editor, 0),
            WireMultiviewView::Multiview
        );
        editor.confidence_views[0] = true;
        assert_eq!(
            live_view(&multiviews, &editor, 0),
            WireMultiviewView::Confidence
        );
    }

    #[test]
    fn draft_definition_validates_fields_and_updates_meters() {
        let mut draft = MultiviewDraft {
            name: "  Wall  ".into(),
            sources: "program,preview".into(),
            overlays: WireMultiviewOverlays {
                meters: true,
                ..WireMultiviewOverlays::NONE
            },
            ..MultiviewDraft::default()
        };
        let definition = draft.definition().unwrap();
        assert_eq!(definition.name, "Wall");
        assert_eq!(definition.audio_meters, definition.sources);
        assert_eq!(draft.meters, "program,preview");
        assert_eq!(draft.local_error, None);

        draft.sources = "nope".into();
        assert_eq!(draft.definition(), Err("Invalid multiview sources"));
        assert_eq!(draft.local_error, Some("Invalid multiview sources"));

        draft.sources = "program".into();
        draft.confidence = "bad".into();
        assert_eq!(draft.definition(), Err("Invalid multiview confidence"));
        draft.confidence = "none".into();
        draft.confidence_display = "bad".into();
        assert_eq!(
            draft.definition(),
            Err("Invalid multiview confidence display")
        );
        draft.confidence_display = "inline".into();
        draft.meters = "bad".into();
        assert_eq!(draft.definition(), Err("Invalid multiview meters"));
        draft.meters.clear();
        draft.name = "  ".into();
        assert_eq!(draft.definition(), Err("Enter a multiview name"));
    }

    #[test]
    fn summary_line_reads_in_both_languages() {
        let slot = WireMultiviewSlot {
            slot: 2,
            definition: WireMultiviewDefinition {
                name: "Wall".into(),
                columns: 2,
                rows: 2,
                sources: vec![WireMultiviewSource::Program, WireMultiviewSource::Preview],
                confidence: WireMultiviewConfidence::None,
                confidence_display: WireMultiviewConfidenceDisplay::Inline,
                overlays: WireMultiviewOverlays {
                    labels: true,
                    ..WireMultiviewOverlays::NONE
                },
                audio_meters: Vec::new(),
            },
        };
        let en = summary_line(Locale::ENGLISH, &slot);
        assert!(en.contains("Wall"), "{en}");
        assert_ne!(summary_line(Locale::new(Language::Spanish), &slot), en);
    }
}
