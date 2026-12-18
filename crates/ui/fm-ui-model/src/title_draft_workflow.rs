//! Title editor local drafts: structured crawl configuration and data rows.
//!
//! The titles panel's structured crawl editor parses and writes the canonical
//! `freemix-crawl 1` document while preserving its item section verbatim, and
//! the data-row editor parses `Name=value` drafts and previews their mapping
//! against the title template. Keeping those pure draft helpers here lets any
//! shell edit the same documents and show identical previews.

use core::fmt::Write as _;

use fm_protocol::{TitlePreviewBoundValue, TitleRowValue};

use crate::i18n::{Locale, Msg};
use crate::title_editor::TitleEditorPresentation;

/// One crawl mode token the structured crawl editor writes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CrawlModeDraft {
    Crawl,
    CrawlRight,
    Roll,
    RollDown,
}

impl CrawlModeDraft {
    pub const ALL: [Self; 4] = [Self::Crawl, Self::CrawlRight, Self::Roll, Self::RollDown];

    /// The canonical document token.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Crawl => "crawl",
            Self::CrawlRight => "crawl_right",
            Self::Roll => "roll",
            Self::RollDown => "roll_down",
        }
    }

    fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.token() == token)
    }
}

/// One alignment token the structured crawl editor writes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CrawlAlignmentDraft {
    Start,
    Center,
    End,
}

impl CrawlAlignmentDraft {
    pub const ALL: [Self; 3] = [Self::Start, Self::Center, Self::End];

    /// The canonical document token.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Center => "center",
            Self::End => "end",
        }
    }

    fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|value| value.token() == token)
    }
}

/// The configuration lines of a canonical crawl document, with the document's
/// item section kept verbatim so structured edits preserve item text, fill,
/// and logo styles.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CrawlConfigDraft {
    pub mode: CrawlModeDraft,
    pub bounds_x: i32,
    pub bounds_y: i32,
    pub bounds_width: u32,
    pub bounds_height: u32,
    pub speed_pixels: u32,
    pub speed_seconds: u32,
    pub frame_rate_numerator: u32,
    pub frame_rate_denominator: u32,
    pub start_frame: u64,
    pub separator: String,
    pub gap_px: u32,
    pub font_family: String,
    pub font_size_px: u32,
    pub fill: String,
    pub background: String,
    pub opacity: u8,
    pub horizontal: CrawlAlignmentDraft,
    pub vertical: CrawlAlignmentDraft,
    pub items_section: String,
}

fn encode_crawl_text(text: &str) -> String {
    let mut output = String::from("x");
    for byte in text.bytes() {
        let _ = write!(&mut output, "{byte:02x}");
    }
    output
}

fn decode_crawl_text(token: &str) -> Option<String> {
    let hex = token.strip_prefix('x')?;
    if hex.len() % 2 != 0 {
        return None;
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    for chunk in hex.as_bytes().chunks(2) {
        let pair = core::str::from_utf8(chunk).ok()?;
        bytes.push(u8::from_str_radix(pair, 16).ok()?);
    }
    String::from_utf8(bytes).ok()
}

fn is_crawl_color(token: &str) -> bool {
    let bytes = token.as_bytes();
    bytes.len() == 9 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit)
}

fn is_crawl_background(token: &str) -> bool {
    token == "none" || is_crawl_color(token)
}

fn single_crawl_field<'a>(values: &[&'a str]) -> Option<&'a str> {
    (values.len() == 1).then_some(values[0])
}

impl CrawlConfigDraft {
    /// Parses a canonical crawl document's configuration while keeping its
    /// item section verbatim, or `None` when the document is not canonical.
    #[must_use]
    pub fn parse(document: &str) -> Option<Self> {
        let lines: Vec<&str> = document.lines().collect();
        if lines.len() < 14 || lines[0] != "freemix-crawl 1" {
            return None;
        }
        let fields = |index: usize, key: &str| {
            lines
                .get(index)?
                .strip_prefix(key)
                .map(|rest| rest.split(' ').collect::<Vec<_>>())
        };
        let mode = CrawlModeDraft::from_token(single_crawl_field(&fields(1, "mode ")?)?)?;
        let bounds = fields(2, "bounds ")?;
        if bounds.len() != 4 {
            return None;
        }
        let speed = fields(3, "speed ")?;
        if speed.len() != 2 {
            return None;
        }
        let frame_rate = fields(4, "frame_rate ")?;
        if frame_rate.len() != 2 {
            return None;
        }
        let start_frame = single_crawl_field(&fields(5, "start_frame ")?)?
            .parse()
            .ok()?;
        let separator = decode_crawl_text(single_crawl_field(&fields(6, "separator ")?)?)?;
        let gap_px = single_crawl_field(&fields(7, "gap ")?)?.parse().ok()?;
        let font = fields(8, "font ")?;
        if font.len() != 2 {
            return None;
        }
        let fill = single_crawl_field(&fields(9, "fill ")?)?;
        if !is_crawl_color(fill) {
            return None;
        }
        let background = single_crawl_field(&fields(10, "background ")?)?;
        if !is_crawl_background(background) {
            return None;
        }
        let opacity = single_crawl_field(&fields(11, "opacity ")?)?.parse().ok()?;
        let alignment = fields(12, "alignment ")?;
        if alignment.len() != 2 {
            return None;
        }
        if !lines[13].starts_with("items ") {
            return None;
        }
        Some(Self {
            mode,
            bounds_x: bounds[0].parse().ok()?,
            bounds_y: bounds[1].parse().ok()?,
            bounds_width: bounds[2].parse().ok()?,
            bounds_height: bounds[3].parse().ok()?,
            speed_pixels: speed[0].parse().ok()?,
            speed_seconds: speed[1].parse().ok()?,
            frame_rate_numerator: frame_rate[0].parse().ok()?,
            frame_rate_denominator: frame_rate[1].parse().ok()?,
            start_frame,
            separator,
            gap_px,
            font_family: decode_crawl_text(font[0])?,
            font_size_px: font[1].parse().ok()?,
            fill: fill.to_owned(),
            background: background.to_owned(),
            opacity,
            horizontal: CrawlAlignmentDraft::from_token(alignment[0])?,
            vertical: CrawlAlignmentDraft::from_token(alignment[1])?,
            items_section: lines[13..].join("\n"),
        })
    }

    /// The canonical `freemix-crawl 1` document for this draft, or `None`
    /// when a required value is invalid.
    #[must_use]
    pub fn to_document(&self) -> Option<String> {
        if self.speed_pixels == 0
            || self.speed_seconds == 0
            || self.frame_rate_numerator == 0
            || self.frame_rate_denominator == 0
            || !is_crawl_color(&self.fill)
            || !is_crawl_background(&self.background)
            || !self.items_section.starts_with("items ")
        {
            return None;
        }
        let mut document = String::new();
        let _ = writeln!(document, "freemix-crawl 1");
        let _ = writeln!(document, "mode {}", self.mode.token());
        let _ = writeln!(
            document,
            "bounds {} {} {} {}",
            self.bounds_x, self.bounds_y, self.bounds_width, self.bounds_height
        );
        let _ = writeln!(
            document,
            "speed {} {}",
            self.speed_pixels, self.speed_seconds
        );
        let _ = writeln!(
            document,
            "frame_rate {} {}",
            self.frame_rate_numerator, self.frame_rate_denominator
        );
        let _ = writeln!(document, "start_frame {}", self.start_frame);
        let _ = writeln!(document, "separator {}", encode_crawl_text(&self.separator));
        let _ = writeln!(document, "gap {}", self.gap_px);
        let _ = writeln!(
            document,
            "font {} {}",
            encode_crawl_text(&self.font_family),
            self.font_size_px
        );
        let _ = writeln!(document, "fill {}", self.fill);
        let _ = writeln!(document, "background {}", self.background);
        let _ = writeln!(document, "opacity {}", self.opacity);
        let _ = writeln!(
            document,
            "alignment {} {}",
            self.horizontal.token(),
            self.vertical.token()
        );
        document.push_str(&self.items_section);
        document.push('\n');
        Some(document)
    }
}

/// Parses a `Name=value` per-line title data row.
///
/// # Errors
///
/// Returns `Err(())` when a non-comment line is not `Name=value` or names an
/// empty field.
#[allow(clippy::result_unit_err)] // the editor only asks whether the draft parses
pub fn parse_title_row_draft(draft: &str) -> Result<Vec<TitleRowValue>, ()> {
    let mut values = Vec::new();
    for line in draft.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((field, value)) = line.split_once('=') else {
            return Err(());
        };
        let field = field.trim();
        if field.is_empty() {
            return Err(());
        }
        values.push(TitleRowValue {
            field: field.to_owned(),
            value: value.trim().to_owned(),
        });
    }
    Ok(values)
}

/// Parses blank-line-separated title data rows, one `Name=value` per line.
///
/// # Errors
///
/// Returns `Err(())` when a line is malformed or the draft holds no rows.
#[allow(clippy::result_unit_err)] // the editor only asks whether the draft parses
pub fn parse_title_row_cursor_draft(draft: &str) -> Result<Vec<Vec<TitleRowValue>>, ()> {
    let mut rows = Vec::new();
    let mut current = Vec::new();
    for line in draft.lines() {
        let line = line.trim();
        if line.is_empty() {
            if !current.is_empty() {
                rows.push(core::mem::take(&mut current));
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let Some((field, value)) = line.split_once('=') else {
            return Err(());
        };
        let field = field.trim();
        if field.is_empty() {
            return Err(());
        }
        current.push(TitleRowValue {
            field: field.to_owned(),
            value: value.trim().to_owned(),
        });
    }
    if !current.is_empty() {
        rows.push(current);
    }
    if rows.is_empty() {
        return Err(());
    }
    Ok(rows)
}

/// A local preview of a data row against the title's replicated fields.
#[must_use]
pub fn preview_bound_text(value: &TitlePreviewBoundValue) -> String {
    match value {
        TitlePreviewBoundValue::Text(text) => format!("\"{text}\""),
        TitlePreviewBoundValue::Number(number) => number.to_string(),
        TitlePreviewBoundValue::Color {
            red,
            green,
            blue,
            alpha,
        } => format!("#{red:02x}{green:02x}{blue:02x}{alpha:02x}"),
        TitlePreviewBoundValue::Image(image) => format!("image:{image}"),
        TitlePreviewBoundValue::Visible(visible) => format!("visible:{visible}"),
    }
}

/// A local data-row preview: which template fields the draft names, their
/// input text, and the parsed values (or a notice when the draft is empty).
#[must_use]
pub fn row_preview_text(l: Locale, presentation: &TitleEditorPresentation, draft: &str) -> String {
    let Ok(values) = parse_title_row_draft(draft) else {
        return l.text(Msg::TitleRowEmpty).to_owned();
    };
    if values.is_empty() {
        return l.text(Msg::TitleRowEmpty).to_owned();
    }
    let mut lines = vec![l.text(Msg::TitleRowPreviewHeading).to_owned()];
    for value in values {
        match presentation
            .fields
            .iter()
            .find(|field| field.name == value.field)
        {
            Some(field) => lines.push(format!(
                "{}: {} -> {}",
                value.field, field.input, value.value
            )),
            None => lines.push(format!("{}: {}", value.field, l.text(Msg::TitleRowUnknown))),
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::WireTitleFieldId;
    use fm_types::InputId;

    use super::*;
    use crate::i18n::Language;
    use crate::title_editor::{FieldPresentation, FieldType};

    const FULL_CRAWL_DOCUMENT: &str = "freemix-crawl 1\nmode crawl\nbounds 10 8 300 40\nspeed 120 1\nframe_rate 30 1\nstart_frame 0\nseparator x7c\ngap 5\nfont x637261776c2d66616365 20\nfill #ffffffff\nbackground none\nopacity 255\nalignment start center\nitems 2\nitem x4669727374 none none 0\nitem x5365636f6e64 #ff0000ff none 0\n";

    #[test]
    fn crawl_config_draft_edits_configuration_and_preserves_items() {
        let mut config = CrawlConfigDraft::parse(FULL_CRAWL_DOCUMENT).unwrap();
        assert_eq!(config.to_document().as_deref(), Some(FULL_CRAWL_DOCUMENT));
        config.mode = CrawlModeDraft::Roll;
        config.start_frame = 42;
        config.separator = "Queued".into();
        config.font_family = "Sans".into();
        config.font_size_px = 32;
        config.horizontal = CrawlAlignmentDraft::Center;
        config.background = "#112233ff".into();
        let document = config.to_document().unwrap();
        assert!(document.contains("mode roll\n"), "{document}");
        assert!(document.contains("start_frame 42\n"), "{document}");
        assert!(document.contains("separator x517565756564\n"), "{document}");
        assert!(document.contains("font x53616e73 32\n"), "{document}");
        assert!(document.contains("background #112233ff\n"), "{document}");
        assert!(document.contains("alignment center center\n"), "{document}");
        assert!(
            document.ends_with(
                "items 2\nitem x4669727374 none none 0\nitem x5365636f6e64 #ff0000ff none 0\n"
            ),
            "{document}"
        );
        assert_eq!(
            CrawlConfigDraft::parse(&document)
                .unwrap()
                .to_document()
                .as_deref(),
            Some(document.as_str())
        );
        assert!(CrawlConfigDraft::parse("freemix-crawl 1\n").is_none());
        config.fill = "blue".into();
        assert!(config.to_document().is_none());
        assert_eq!(CrawlModeDraft::Roll.token(), "roll");
        assert_eq!(CrawlAlignmentDraft::Center.token(), "center");
        assert_eq!(CrawlModeDraft::ALL.len(), 4);
        assert_eq!(CrawlAlignmentDraft::ALL.len(), 3);
    }

    #[test]
    fn crawl_config_refuses_malformed_documents() {
        for broken in [
            "",
            "freemix-crawl 2\n",
            "freemix-crawl 1\nmode orbit\n",
            "freemix-crawl 1\nmode crawl\nbounds 10 8 300\n",
            "freemix-crawl 1\nmode crawl\nbounds 10 8 300 40\nspeed 120\n",
            "freemix-crawl 1\nmode crawl\nbounds 10 8 300 40\nspeed 120 1\nframe_rate 30\n",
        ] {
            assert!(CrawlConfigDraft::parse(broken).is_none(), "{broken:?}");
        }
    }

    #[test]
    fn data_row_drafts_parse_and_preview() {
        assert_eq!(
            parse_title_row_draft("# comment\nName = Ada\nScore = 1\n"),
            Ok(vec![
                TitleRowValue {
                    field: "Name".into(),
                    value: "Ada".into(),
                },
                TitleRowValue {
                    field: "Score".into(),
                    value: "1".into(),
                },
            ])
        );
        assert!(parse_title_row_draft("broken").is_err());
        assert!(parse_title_row_draft("=value").is_err());
        assert_eq!(
            parse_title_row_cursor_draft("Name=Ada\nScore=1\n\nName=Bo\nScore=2").unwrap(),
            vec![
                vec![
                    TitleRowValue {
                        field: "Name".into(),
                        value: "Ada".into(),
                    },
                    TitleRowValue {
                        field: "Score".into(),
                        value: "1".into(),
                    },
                ],
                vec![
                    TitleRowValue {
                        field: "Name".into(),
                        value: "Bo".into(),
                    },
                    TitleRowValue {
                        field: "Score".into(),
                        value: "2".into(),
                    },
                ],
            ]
        );
        assert!(parse_title_row_cursor_draft("  \n").is_err());
        assert!(parse_title_row_cursor_draft("broken").is_err());
        assert_eq!(
            preview_bound_text(&TitlePreviewBoundValue::Text("Ada".into())),
            "\"Ada\""
        );
        assert_eq!(
            preview_bound_text(&TitlePreviewBoundValue::Color {
                red: 1,
                green: 2,
                blue: 3,
                alpha: 255,
            }),
            "#010203ff"
        );
        assert_eq!(
            preview_bound_text(&TitlePreviewBoundValue::Visible(true)),
            "visible:true"
        );
    }

    #[test]
    fn row_preview_text_names_known_and_unknown_fields() {
        let presentation = TitleEditorPresentation {
            title: InputId::new(NonZeroU128::new(1).unwrap()),
            name: "Title".into(),
            on_air: false,
            live_revision: 1,
            base_revision: 1,
            dirty: false,
            stale: false,
            pending: false,
            previewed: false,
            can_edit: true,
            take_channel: 1,
            fields: vec![FieldPresentation {
                id: WireTitleFieldId::new(NonZeroU128::new(1).unwrap()),
                name: "Name".into(),
                field_type: FieldType::Text,
                live_value: None,
                input: "Ada".into(),
                error: None,
                dirty: false,
                changed_upstream: false,
                conflict: None,
            }],
            operations: Vec::new(),
            notice: None,
        };
        let english = Locale::ENGLISH;
        assert_eq!(
            row_preview_text(english, &presentation, "Name=Ada"),
            format!(
                "{}\nName: Ada -> Ada",
                english.text(Msg::TitleRowPreviewHeading)
            )
        );
        assert_eq!(
            row_preview_text(english, &presentation, "Missing=1"),
            format!(
                "{}\nMissing: {}",
                english.text(Msg::TitleRowPreviewHeading),
                english.text(Msg::TitleRowUnknown)
            )
        );
        let spanish = Locale::new(Language::Spanish);
        assert_eq!(
            row_preview_text(spanish, &presentation, "  "),
            spanish.text(Msg::TitleRowEmpty).to_owned()
        );
    }
}
