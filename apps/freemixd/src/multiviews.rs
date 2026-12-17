//! Two independent project multiview definitions (SW-011, Protocol 2.182).
//!
//! The definitions are validated with `fm-compositor`'s bounded multiview
//! model (1x1 through 4x4 grids, Program/Preview/Input/Mix cell sources,
//! confidence mode, confidence-view routing, chosen audio meters, and
//! overlay intent flags) and persisted beside the bundle in `multiviews.v2`.
//! The file is strict and canonical: version 2, slots in ascending order,
//! one tab-separated line per configured slot.

use std::fmt::Write as _;
use std::path::Path;

use fm_compositor::{
    ConfidenceDisplay, ConfidenceMode, FitPolicy, GridLayout, ImageFrame, MultiviewDefinition,
    MultiviewOverlays, MultiviewSource, Rgba8,
};
use fm_protocol::{
    MultiviewOperation, MultiviewRequest, MultiviewResponse, WireInputId, WireMultiviewConfidence,
    WireMultiviewConfidenceDisplay, WireMultiviewDefinition, WireMultiviewOverlays,
    WireMultiviewSlot, WireMultiviewSource,
};
use fm_types::InputId;

pub(crate) const MULTIVIEWS_FILE: &str = "multiviews.v2";
const VERSION: &str = "2";

/// The daemon's two multiview slots, index 0 for slot 1 and 1 for slot 2.
#[derive(Default)]
pub(crate) struct Multiviews {
    slots: [Option<MultiviewDefinition>; 2],
}

impl Multiviews {
    /// Loads the persisted definitions; a missing or malformed file leaves
    /// the slots empty rather than preventing the daemon from starting.
    pub(crate) fn load(bundle_root: &Path) -> Self {
        let path = bundle_root.join(MULTIVIEWS_FILE);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(error) => {
                eprintln!("FREEMIXD_MULTIVIEWS\tstate=read_failed\terror={error}");
                return Self::default();
            }
        };
        let mut lines = text.lines();
        if lines.next() != Some("version=2") {
            eprintln!("FREEMIXD_MULTIVIEWS\tstate=bad_version");
            return Self::default();
        }
        let mut loaded = Self::default();
        let mut previous_slot = 0_u8;
        for line in lines {
            if line.is_empty() {
                continue;
            }
            match parse_line(line) {
                Ok((slot, definition)) if slot > previous_slot => {
                    previous_slot = slot;
                    loaded.slots[usize::from(slot - 1)] = Some(definition);
                }
                Ok((slot, _)) => {
                    eprintln!("FREEMIXD_MULTIVIEWS\tstate=out_of_order\tslot={slot}");
                    return Self::default();
                }
                Err(error) => {
                    eprintln!("FREEMIXD_MULTIVIEWS\tstate=malformed\terror={error}");
                    return Self::default();
                }
            }
        }
        loaded
    }

    /// Writes the configured slots atomically enough for a restart to resume.
    fn save(&self, bundle_root: &Path) -> std::io::Result<()> {
        let mut text = format!("version={VERSION}\n");
        for (index, slot) in self.slots.iter().enumerate() {
            let Some(definition) = slot else {
                continue;
            };
            let definition = to_wire(definition);
            let _ = writeln!(
                text,
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                index + 1,
                encode_hex(&definition.name),
                definition.columns,
                definition.rows,
                encode_sources(&definition.sources),
                confidence_token(definition.confidence),
                definition.overlays.bits(),
                confidence_display_token(definition.confidence_display),
                encode_meters(&definition.audio_meters),
            );
        }
        let path = bundle_root.join(MULTIVIEWS_FILE);
        let temporary = bundle_root.join(format!("{MULTIVIEWS_FILE}.tmp"));
        std::fs::write(&temporary, text)?;
        std::fs::rename(temporary, path)
    }

    fn response(
        &self,
        protocol: fm_protocol::ProtocolVersion,
        request_id: String,
        selected: Option<WireInputId>,
        error: Option<String>,
    ) -> MultiviewResponse {
        let slots = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(index, definition)| {
                let definition = definition.as_ref()?;
                Some(WireMultiviewSlot {
                    slot: u8::try_from(index + 1).ok()?,
                    definition: to_wire(definition),
                })
            })
            .collect();
        MultiviewResponse {
            protocol,
            request_id,
            slots,
            selected,
            error,
        }
    }

    /// The current configured slots in a response for a click-to-Preview
    /// operation (SW-011, Protocol 2.185).
    pub(crate) fn preview_response(
        &self,
        protocol: fm_protocol::ProtocolVersion,
        request_id: String,
        selected: Option<WireInputId>,
        error: Option<String>,
    ) -> MultiviewResponse {
        self.response(protocol, request_id, selected, error)
    }

    /// Both configured slot definitions, in slot order (SW-011 display
    /// routing).
    pub(crate) fn definitions(&self) -> [Option<MultiviewDefinition>; 2] {
        self.slots.clone()
    }

    /// One configured slot's stored definition, cloned for a live frame.
    pub(crate) fn definition(&self, slot: u8) -> Option<MultiviewDefinition> {
        if !(1..=2).contains(&slot) {
            return None;
        }
        self.slots[usize::from(slot - 1)].clone()
    }

    /// Applies one multiview state operation and returns the resulting state.
    #[allow(clippy::too_many_lines)] // set/clear/status share response construction
    pub(crate) fn configure(
        &mut self,
        request: MultiviewRequest,
        bundle_root: &Path,
        known_inputs: &[InputId],
    ) -> MultiviewResponse {
        let protocol = request.protocol;
        let request_id = request.request_id;
        match request.operation {
            MultiviewOperation::Status => self.response(protocol, request_id, None, None),
            MultiviewOperation::Set { slot, definition } => {
                if !(1..=2).contains(&slot) {
                    return self.response(
                        protocol,
                        request_id,
                        None,
                        Some("multiview slot must be 1 or 2".to_owned()),
                    );
                }
                let definition = match from_wire(&definition) {
                    Ok(definition) => definition,
                    Err(error) => {
                        return self.response(protocol, request_id, None, Some(error));
                    }
                };
                for source in &definition.sources {
                    if let MultiviewSource::Input(input) = source
                        && !known_inputs.contains(input)
                    {
                        return self.response(
                            protocol,
                            request_id,
                            None,
                            Some(format!("multiview input {input} does not exist")),
                        );
                    }
                }
                let index = usize::from(slot - 1);
                let previous = self.slots[index].replace(definition);
                if let Err(error) = self.save(bundle_root) {
                    self.slots[index] = previous;
                    return self.response(
                        protocol,
                        request_id,
                        None,
                        Some(format!("multiviews could not be persisted: {error}")),
                    );
                }
                self.response(protocol, request_id, None, None)
            }
            MultiviewOperation::Clear { slot } => {
                if !(1..=2).contains(&slot) {
                    return self.response(
                        protocol,
                        request_id,
                        None,
                        Some("multiview slot must be 1 or 2".to_owned()),
                    );
                }
                let index = usize::from(slot - 1);
                let previous = self.slots[index].take();
                if let Err(error) = self.save(bundle_root) {
                    self.slots[index] = previous;
                    return self.response(
                        protocol,
                        request_id,
                        None,
                        Some(format!("multiviews could not be persisted: {error}")),
                    );
                }
                self.response(protocol, request_id, None, None)
            }
            MultiviewOperation::Preview { .. } => self.response(
                protocol,
                request_id,
                None,
                Some("preview is handled by the session loop".to_owned()),
            ),
        }
    }

    /// Renders one configured slot to a premultiplied RGBA8 frame through
    /// `fm-compositor`'s plan/compile path, including confidence-mode behavior.
    #[cfg_attr(not(test), allow(dead_code))]
    #[allow(clippy::too_many_arguments)] // slot, canvas, background, border, fit, and resolver
    pub(crate) fn render_slot<'a>(
        &self,
        slot: u8,
        width: u32,
        height: u32,
        background: Rgba8,
        border_width: u32,
        policy: FitPolicy,
        resolve: impl Fn(MultiviewSource) -> Option<&'a ImageFrame>,
    ) -> Result<ImageFrame, String> {
        if !(1..=2).contains(&slot) {
            return Err("multiview slot must be 1 or 2".to_owned());
        }
        let definition = self
            .slots
            .get(usize::from(slot - 1))
            .and_then(Option::as_ref)
            .ok_or_else(|| format!("multiview slot {slot} is not configured"))?;
        fm_compositor::render_multiview_frame(
            definition,
            width,
            height,
            background,
            border_width,
            policy,
            resolve,
        )
        .map_err(|error| error.to_string())
    }
}

fn from_wire(definition: &WireMultiviewDefinition) -> Result<MultiviewDefinition, String> {
    let layout = GridLayout::new(definition.columns, definition.rows)
        .map_err(|error| format!("multiview layout: {error}"))?;
    let sources = definition
        .sources
        .iter()
        .map(|source| match source {
            WireMultiviewSource::Program => MultiviewSource::Program,
            WireMultiviewSource::Preview => MultiviewSource::Preview,
            WireMultiviewSource::Input(input) => MultiviewSource::Input(input.to_domain()),
            WireMultiviewSource::Mix(mix) => MultiviewSource::Mix(*mix),
        })
        .collect();
    let confidence = match definition.confidence {
        WireMultiviewConfidence::None => ConfidenceMode::None,
        WireMultiviewConfidence::InputsOnly => ConfidenceMode::InputsOnly,
        WireMultiviewConfidence::SingleInput(input) => {
            ConfidenceMode::SingleInput(input.to_domain())
        }
    };
    let confidence_display = match definition.confidence_display {
        WireMultiviewConfidenceDisplay::Inline => ConfidenceDisplay::Inline,
        WireMultiviewConfidenceDisplay::Separate => ConfidenceDisplay::Separate,
    };
    let audio_meters = definition
        .audio_meters
        .iter()
        .map(|source| match source {
            WireMultiviewSource::Program => MultiviewSource::Program,
            WireMultiviewSource::Preview => MultiviewSource::Preview,
            WireMultiviewSource::Input(input) => MultiviewSource::Input(input.to_domain()),
            WireMultiviewSource::Mix(mix) => MultiviewSource::Mix(*mix),
        })
        .collect();
    let overlays = MultiviewOverlays {
        labels: definition.overlays.labels,
        tally: definition.overlays.tally,
        clocks: definition.overlays.clocks,
        meters: definition.overlays.meters,
    };
    let definition = MultiviewDefinition::new(
        definition.name.clone(),
        layout,
        sources,
        confidence,
        overlays,
    )
    .map_err(|error| format!("multiview definition: {error}"))?
    .with_confidence_display(confidence_display)
    .with_audio_meters(audio_meters);
    definition
        .validate()
        .map_err(|error| format!("multiview definition: {error}"))?;
    Ok(definition)
}

fn to_wire(definition: &MultiviewDefinition) -> WireMultiviewDefinition {
    let sources = definition
        .sources
        .iter()
        .map(|source| match source {
            MultiviewSource::Program => WireMultiviewSource::Program,
            MultiviewSource::Preview => WireMultiviewSource::Preview,
            MultiviewSource::Input(input) => {
                WireMultiviewSource::Input(WireInputId::from_domain(*input))
            }
            MultiviewSource::Mix(mix) => WireMultiviewSource::Mix(*mix),
        })
        .collect();
    let confidence = match definition.confidence {
        ConfidenceMode::None => WireMultiviewConfidence::None,
        ConfidenceMode::InputsOnly => WireMultiviewConfidence::InputsOnly,
        ConfidenceMode::SingleInput(input) => {
            WireMultiviewConfidence::SingleInput(WireInputId::from_domain(input))
        }
    };
    let confidence_display = match definition.confidence_display {
        ConfidenceDisplay::Inline => WireMultiviewConfidenceDisplay::Inline,
        ConfidenceDisplay::Separate => WireMultiviewConfidenceDisplay::Separate,
    };
    let audio_meters = definition
        .audio_meters
        .iter()
        .map(|source| match source {
            MultiviewSource::Program => WireMultiviewSource::Program,
            MultiviewSource::Preview => WireMultiviewSource::Preview,
            MultiviewSource::Input(input) => {
                WireMultiviewSource::Input(WireInputId::from_domain(*input))
            }
            MultiviewSource::Mix(mix) => WireMultiviewSource::Mix(*mix),
        })
        .collect();
    let overlays = WireMultiviewOverlays {
        labels: definition.overlays.labels,
        tally: definition.overlays.tally,
        clocks: definition.overlays.clocks,
        meters: definition.overlays.meters,
    };
    WireMultiviewDefinition {
        name: definition.name.clone(),
        columns: definition.layout.columns(),
        rows: definition.layout.rows(),
        sources,
        confidence,
        confidence_display,
        overlays,
        audio_meters,
    }
}

fn encode_hex(text: &str) -> String {
    let mut output = String::from("x");
    for byte in text.bytes() {
        let _ = write!(&mut output, "{byte:02x}");
    }
    output
}

fn decode_hex(token: &str) -> Result<String, String> {
    let hex = token
        .strip_prefix('x')
        .ok_or_else(|| "name is not hex encoded".to_owned())?;
    if hex.len() % 2 != 0 {
        return Err("name hex has odd length".to_owned());
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    for chunk in hex.as_bytes().chunks(2) {
        let pair = core::str::from_utf8(chunk).map_err(|_| "name hex is not UTF-8".to_owned())?;
        bytes.push(
            u8::from_str_radix(pair, 16).map_err(|_| "name hex digit is invalid".to_owned())?,
        );
    }
    String::from_utf8(bytes).map_err(|_| "name is not UTF-8".to_owned())
}

fn encode_sources(sources: &[WireMultiviewSource]) -> String {
    sources
        .iter()
        .map(|source| match source {
            WireMultiviewSource::Program => "program".to_owned(),
            WireMultiviewSource::Preview => "preview".to_owned(),
            WireMultiviewSource::Input(input) => format!("input:{input}"),
            WireMultiviewSource::Mix(mix) => format!("mix:{mix}"),
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn parse_sources(value: &str) -> Result<Vec<WireMultiviewSource>, String> {
    if value.is_empty() {
        return Err("sources is empty".to_owned());
    }
    value
        .split(',')
        .map(|source| match source {
            "program" => Ok(WireMultiviewSource::Program),
            "preview" => Ok(WireMultiviewSource::Preview),
            source => {
                if let Some(input) = source.strip_prefix("input:") {
                    return input
                        .parse::<u128>()
                        .ok()
                        .and_then(core::num::NonZeroU128::new)
                        .map(|value| WireMultiviewSource::Input(WireInputId::new(value)))
                        .ok_or_else(|| format!("invalid input source {source:?}"));
                }
                if let Some(mix) = source.strip_prefix("mix:") {
                    return mix
                        .parse::<u8>()
                        .map(WireMultiviewSource::Mix)
                        .map_err(|_| format!("invalid mix source {source:?}"));
                }
                Err(format!("invalid multiview source {source:?}"))
            }
        })
        .collect()
}

fn confidence_token(confidence: WireMultiviewConfidence) -> String {
    match confidence {
        WireMultiviewConfidence::None => "none".to_owned(),
        WireMultiviewConfidence::InputsOnly => "inputs_only".to_owned(),
        WireMultiviewConfidence::SingleInput(input) => format!("single_input:{input}"),
    }
}

fn parse_confidence(value: &str) -> Result<WireMultiviewConfidence, String> {
    match value {
        "none" => Ok(WireMultiviewConfidence::None),
        "inputs_only" => Ok(WireMultiviewConfidence::InputsOnly),
        value => value
            .strip_prefix("single_input:")
            .and_then(|input| input.parse::<u128>().ok())
            .and_then(core::num::NonZeroU128::new)
            .map(|input| WireMultiviewConfidence::SingleInput(WireInputId::new(input)))
            .ok_or_else(|| format!("invalid confidence {value:?}")),
    }
}

fn confidence_display_token(display: WireMultiviewConfidenceDisplay) -> &'static str {
    match display {
        WireMultiviewConfidenceDisplay::Inline => "inline",
        WireMultiviewConfidenceDisplay::Separate => "separate",
    }
}

fn parse_confidence_display(value: &str) -> Result<WireMultiviewConfidenceDisplay, String> {
    match value {
        "inline" => Ok(WireMultiviewConfidenceDisplay::Inline),
        "separate" => Ok(WireMultiviewConfidenceDisplay::Separate),
        other => Err(format!("invalid confidence display {other:?}")),
    }
}

fn encode_meters(meters: &[WireMultiviewSource]) -> String {
    if meters.is_empty() {
        "-".to_owned()
    } else {
        encode_sources(meters)
    }
}

fn parse_meters(value: &str) -> Result<Vec<WireMultiviewSource>, String> {
    if value == "-" {
        return Ok(Vec::new());
    }
    if value.is_empty() {
        return Err("audio meters are empty".to_owned());
    }
    parse_sources(value)
}

fn parse_line(line: &str) -> Result<(u8, MultiviewDefinition), String> {
    let parts: Vec<&str> = line.split('\t').collect();
    if parts.len() != 9 {
        return Err("line needs nine tab-separated fields".to_owned());
    }
    let slot = match parts[0] {
        "1" => 1,
        "2" => 2,
        other => return Err(format!("invalid slot {other:?}")),
    };
    let definition = WireMultiviewDefinition {
        name: decode_hex(parts[1])?,
        columns: parts[2]
            .parse()
            .map_err(|_| "columns is not a u8".to_owned())?,
        rows: parts[3]
            .parse()
            .map_err(|_| "rows is not a u8".to_owned())?,
        sources: parse_sources(parts[4])?,
        confidence: parse_confidence(parts[5])?,
        confidence_display: parse_confidence_display(parts[7])?,
        overlays: parts[6]
            .parse::<u8>()
            .ok()
            .and_then(WireMultiviewOverlays::from_bits)
            .ok_or_else(|| "overlays is not a four-bit mask".to_owned())?,
        audio_meters: parse_meters(parts[8])?,
    };
    Ok((slot, from_wire(&definition)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU128;

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn definition(
        name: &str,
        columns: u8,
        rows: u8,
        sources: Vec<WireMultiviewSource>,
        confidence: WireMultiviewConfidence,
        overlays: WireMultiviewOverlays,
    ) -> WireMultiviewDefinition {
        let audio_meters = if overlays.meters {
            sources.clone()
        } else {
            Vec::new()
        };
        WireMultiviewDefinition {
            name: name.into(),
            columns,
            rows,
            sources,
            confidence,
            confidence_display: WireMultiviewConfidenceDisplay::Inline,
            overlays,
            audio_meters,
        }
    }

    fn request(operation: MultiviewOperation) -> MultiviewRequest {
        MultiviewRequest {
            protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
            request_id: "mv-1".into(),
            operation,
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)] // two slots, persistence, restore, and clear
    fn two_independent_multiviews_persist_restore_and_clear() {
        let root = std::env::temp_dir().join(format!(
            "freemix-multiviews-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let known = [input(7), input(9)];
        let mut state = Multiviews::default();
        let status = state.configure(request(MultiviewOperation::Status), &root, &known);
        assert!(status.slots.is_empty());
        assert!(status.error.is_none());

        let mut first = definition(
            "Studio A",
            2,
            2,
            vec![
                WireMultiviewSource::Program,
                WireMultiviewSource::Input(WireInputId::from_domain(input(7))),
                WireMultiviewSource::Mix(2),
            ],
            WireMultiviewConfidence::InputsOnly,
            WireMultiviewOverlays {
                labels: true,
                tally: true,
                clocks: false,
                meters: true,
            },
        );
        first.confidence_display = WireMultiviewConfidenceDisplay::Separate;
        first.audio_meters = vec![
            WireMultiviewSource::Program,
            WireMultiviewSource::Input(WireInputId::from_domain(input(7))),
        ];
        let second = definition(
            "Studio B",
            1,
            2,
            vec![
                WireMultiviewSource::Preview,
                WireMultiviewSource::Input(WireInputId::from_domain(input(9))),
            ],
            WireMultiviewConfidence::SingleInput(WireInputId::from_domain(input(9))),
            WireMultiviewOverlays {
                labels: false,
                tally: true,
                clocks: true,
                meters: false,
            },
        );
        let response = state.configure(
            request(MultiviewOperation::Set {
                slot: 1,
                definition: first.clone(),
            }),
            &root,
            &known,
        );
        assert!(response.error.is_none(), "{response:?}");
        assert_eq!(response.slots.len(), 1);
        assert_eq!(response.slots[0].slot, 1);
        let response = state.configure(
            request(MultiviewOperation::Set {
                slot: 2,
                definition: second.clone(),
            }),
            &root,
            &known,
        );
        assert!(response.error.is_none(), "{response:?}");
        assert_eq!(response.slots.len(), 2);
        assert_eq!(response.slots[1].slot, 2);

        let document = std::fs::read_to_string(root.join(MULTIVIEWS_FILE)).unwrap();
        assert!(document.starts_with("version=2\n"), "{document}");
        assert!(
            document.contains(
                "1\tx53747564696f2041\t2\t2\tprogram,input:7,mix:2\tinputs_only\t11\tseparate\tprogram,input:7\n"
            ),
            "{document}"
        );
        assert!(
            document.contains(
                "2\tx53747564696f2042\t1\t2\tpreview,input:9\tsingle_input:9\t6\tinline\t-\n"
            ),
            "{document}"
        );

        let mut restored = Multiviews::load(&root);
        let status = restored.configure(request(MultiviewOperation::Status), &root, &known);
        assert!(status.error.is_none());
        assert_eq!(status.slots[0].definition, first);
        assert_eq!(status.slots[1].definition, second);

        let cleared = restored.configure(
            request(MultiviewOperation::Clear { slot: 1 }),
            &root,
            &known,
        );
        assert!(cleared.error.is_none());
        assert_eq!(cleared.slots.len(), 1);
        assert_eq!(cleared.slots[0].slot, 2);
        let reloaded = Multiviews::load(&root);
        let status = reloaded.response(
            fm_protocol::CURRENT_PROTOCOL_VERSION,
            "status".into(),
            None,
            None,
        );
        assert_eq!(status.slots.len(), 1);
        assert_eq!(status.slots[0].slot, 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalid_multiview_definitions_leave_the_state_unchanged() {
        let root = std::env::temp_dir().join(format!(
            "freemix-multiviews-invalid-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let known = [input(7)];
        let mut state = Multiviews::default();
        let duplicated = definition(
            "Duplicate",
            2,
            1,
            vec![WireMultiviewSource::Program, WireMultiviewSource::Program],
            WireMultiviewConfidence::None,
            WireMultiviewOverlays::NONE,
        );
        let response = state.configure(
            request(MultiviewOperation::Set {
                slot: 1,
                definition: duplicated,
            }),
            &root,
            &known,
        );
        assert!(response.error.is_some());
        assert!(response.slots.is_empty());

        let missing_input = definition(
            "Missing",
            1,
            1,
            vec![WireMultiviewSource::Input(WireInputId::from_domain(input(
                42,
            )))],
            WireMultiviewConfidence::None,
            WireMultiviewOverlays::NONE,
        );
        let response = state.configure(
            request(MultiviewOperation::Set {
                slot: 1,
                definition: missing_input,
            }),
            &root,
            &known,
        );
        assert!(response.error.unwrap().contains("does not exist"));
        assert!(response.slots.is_empty());

        let mix = definition(
            "Mix",
            1,
            1,
            vec![WireMultiviewSource::Mix(2)],
            WireMultiviewConfidence::None,
            WireMultiviewOverlays::NONE,
        );
        let response = state.configure(
            request(MultiviewOperation::Set {
                slot: 3,
                definition: mix,
            }),
            &root,
            &known,
        );
        assert!(response.error.is_some());
        assert!(response.slots.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    fn solid(color: [u8; 4]) -> ImageFrame {
        ImageFrame::new(2, 2, 8, color.iter().copied().cycle().take(16).collect()).unwrap()
    }

    #[test]
    fn persisted_slots_render_cells_and_confidence_modes() {
        let root = std::env::temp_dir().join(format!(
            "freemix-multiviews-render-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let known = [input(7), input(9)];
        let program = solid([255, 0, 0, 255]);
        let input7 = solid([0, 0, 255, 255]);
        let input9 = solid([0, 255, 0, 255]);
        let background = Rgba8::new(0, 0, 0, 255);
        let resolve = |source: MultiviewSource| match source {
            MultiviewSource::Program => Some(&program),
            MultiviewSource::Input(id) if id == input(7) => Some(&input7),
            MultiviewSource::Input(id) if id == input(9) => Some(&input9),
            _ => None,
        };
        let mut state = Multiviews::default();
        let grid = definition(
            "grid",
            2,
            2,
            vec![
                WireMultiviewSource::Program,
                WireMultiviewSource::Input(WireInputId::from_domain(input(7))),
                WireMultiviewSource::Input(WireInputId::from_domain(input(9))),
            ],
            WireMultiviewConfidence::None,
            WireMultiviewOverlays::NONE,
        );
        assert!(
            state
                .configure(
                    request(MultiviewOperation::Set {
                        slot: 1,
                        definition: grid,
                    }),
                    &root,
                    &known,
                )
                .error
                .is_none()
        );
        let loaded = Multiviews::load(&root);
        let frame = loaded
            .render_slot(1, 4, 4, background, 0, FitPolicy::Fit, resolve)
            .unwrap();
        assert_eq!(frame.pixel(1, 1).unwrap().to_bytes(), [255, 0, 0, 255]);
        assert_eq!(frame.pixel(3, 1).unwrap().to_bytes(), [0, 0, 255, 255]);
        assert_eq!(frame.pixel(1, 3).unwrap().to_bytes(), [0, 255, 0, 255]);
        assert_eq!(frame.pixel(3, 3).unwrap().to_bytes(), [0, 0, 0, 255]);
        assert!(
            loaded
                .render_slot(2, 4, 4, background, 0, FitPolicy::Fit, resolve)
                .unwrap_err()
                .contains("not configured")
        );
        assert!(
            loaded
                .render_slot(1, 4, 4, background, 0, FitPolicy::Fit, |_| None)
                .unwrap_err()
                .contains("could not be resolved")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)] // both confidence modes and refusal cases
    fn confidence_modes_filter_inputs_or_show_one_full_frame() {
        let root = std::env::temp_dir().join(format!(
            "freemix-multiviews-confidence-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let known = [input(7)];
        let program = solid([255, 0, 0, 255]);
        let input7 = solid([0, 0, 255, 255]);
        let background = Rgba8::new(10, 20, 30, 255);
        let resolve = |source: MultiviewSource| match source {
            MultiviewSource::Program => Some(&program),
            MultiviewSource::Input(id) if id == input(7) => Some(&input7),
            _ => None,
        };
        let wire_input = WireInputId::from_domain(input(7));
        let mut state = Multiviews {
            slots: [
                Some(
                    from_wire(&definition(
                        "inputs",
                        2,
                        1,
                        vec![
                            WireMultiviewSource::Program,
                            WireMultiviewSource::Input(wire_input),
                        ],
                        WireMultiviewConfidence::InputsOnly,
                        WireMultiviewOverlays::NONE,
                    ))
                    .unwrap(),
                ),
                Some(
                    from_wire(&definition(
                        "single",
                        2,
                        1,
                        vec![
                            WireMultiviewSource::Program,
                            WireMultiviewSource::Input(wire_input),
                        ],
                        WireMultiviewConfidence::SingleInput(wire_input),
                        WireMultiviewOverlays::NONE,
                    ))
                    .unwrap(),
                ),
            ],
        };
        let inputs_only = state
            .render_slot(1, 4, 2, background, 0, FitPolicy::Fit, resolve)
            .unwrap();
        // The Program cell becomes background; the input cell still draws.
        assert_eq!(
            inputs_only.pixel(1, 1).unwrap().to_bytes(),
            [10, 20, 30, 255]
        );
        assert_eq!(
            inputs_only.pixel(3, 1).unwrap().to_bytes(),
            [0, 0, 255, 255]
        );
        let single = state
            .render_slot(2, 4, 2, background, 0, FitPolicy::Fit, resolve)
            .unwrap();
        // A 2x2 source fitted into the 4x2 confidence canvas keeps its
        // aspect ratio: the center columns are blue and the sides background.
        for x in 1..3 {
            for y in 0..2 {
                assert_eq!(single.pixel(x, y).unwrap().to_bytes(), [0, 0, 255, 255]);
            }
        }
        assert_eq!(single.pixel(0, 0).unwrap().to_bytes(), [10, 20, 30, 255]);
        assert_eq!(single.pixel(3, 1).unwrap().to_bytes(), [10, 20, 30, 255]);
        // An inputs-only definition with no input sources refuses instead of
        // silently showing an empty grid.
        state.slots[0] = Some(
            from_wire(&definition(
                "no-inputs",
                1,
                1,
                vec![WireMultiviewSource::Program],
                WireMultiviewConfidence::InputsOnly,
                WireMultiviewOverlays::NONE,
            ))
            .unwrap(),
        );
        assert!(
            state
                .render_slot(1, 2, 2, background, 0, FitPolicy::Fit, resolve)
                .is_err()
        );
        assert!(
            state
                .configure(
                    request(MultiviewOperation::Set {
                        slot: 1,
                        definition: definition(
                            "unused",
                            1,
                            1,
                            vec![WireMultiviewSource::Program],
                            WireMultiviewConfidence::None,
                            WireMultiviewOverlays::NONE,
                        ),
                    }),
                    std::env::temp_dir().as_path(),
                    &known
                )
                .error
                .is_none()
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
