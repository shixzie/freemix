//! Title list/editor presentation helpers.
//!
//! Where a title is on air, names/labels/operation wording, refusal and field
//! error text, and the operator-facing display name of a title input live
//! here so any shell shows identical wording from the shared replicated view.

use fm_types::InputId;

use crate::ClientView;
use crate::i18n::{Arg, Locale, Msg};
use crate::title_editor::{FieldError, FieldType, TitleOperation, TitleRejection};

/// Where a title is desired on air: Program, or the lowest overlay channel
/// keying it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TitleLocation {
    Program,
    Overlay(u8),
}

/// The title's desired location in the replicated view: Program, or the
/// lowest desired active overlay showing it.
#[must_use]
pub fn title_location(view: Option<&ClientView>, title: InputId) -> Option<TitleLocation> {
    let view = view?;
    if view.switcher.desired.program == title {
        return Some(TitleLocation::Program);
    }
    view.desired_overlays
        .iter()
        .filter(|overlay| overlay.active && overlay.source == Some(title))
        .map(|overlay| overlay.channel)
        .min()
        .map(TitleLocation::Overlay)
}

/// The localized description of a title's location.
#[must_use]
pub fn location_text(l: Locale, location: TitleLocation) -> String {
    match location {
        TitleLocation::Program => l.text(Msg::TitleOnProgram).to_owned(),
        TitleLocation::Overlay(channel) => l.format(
            Msg::TitleOnChannel,
            &[("channel", Arg::Plain(u64::from(channel)))],
        ),
    }
}

/// Another source the take channel currently shows, which a Take replaces.
#[must_use]
pub fn view_channel_busy(
    view: Option<&ClientView>,
    channel: u8,
    title: InputId,
) -> Option<InputId> {
    view?
        .desired_overlays
        .iter()
        .find(|overlay| overlay.channel == channel && overlay.active)
        .and_then(|overlay| overlay.source)
        .filter(|source| *source != title)
}

/// The localized label of a title field type.
#[must_use]
pub const fn field_type_label(field_type: FieldType) -> Msg {
    match field_type {
        FieldType::Text => Msg::FieldTypeText,
        FieldType::Number => Msg::FieldTypeNumber,
        FieldType::Color => Msg::FieldTypeColor,
        FieldType::Image => Msg::FieldTypeImage,
    }
}

/// An operation's key label and its enabled tooltip.
#[must_use]
pub const fn operation_label(operation: TitleOperation) -> (Msg, Msg) {
    match operation {
        TitleOperation::Save => (Msg::TitleOpSave, Msg::TitleOpSaveHover),
        TitleOperation::Take => (Msg::TitleOpTake, Msg::TitleOpTakeHover),
        TitleOperation::Update => (Msg::TitleOpUpdate, Msg::TitleOpUpdateHover),
        TitleOperation::OffAir => (Msg::TitleOpOffAir, Msg::TitleOpOffAirHover),
    }
}

/// The localized label of a title command refusal.
#[must_use]
pub const fn rejection_label(reason: TitleRejection) -> Msg {
    match reason {
        TitleRejection::UnknownTitle => Msg::TitleRejUnknownTitle,
        TitleRejection::UnknownField(_) => Msg::TitleRejUnknownField,
        TitleRejection::DuplicateField(_) => Msg::TitleRejDuplicateField,
        TitleRejection::TypeMismatch { .. } => Msg::TitleRejTypeMismatch,
        TitleRejection::InvalidValue(_) => Msg::TitleRejInvalidValue,
        TitleRejection::InvalidFields => Msg::TitleRejInvalidFields,
        TitleRejection::ContentTooLarge => Msg::TitleRejTooLarge,
        TitleRejection::AlreadyOnAir => Msg::TitleRejAlreadyOnAir,
        TitleRejection::NotOnAir => Msg::TitleRejNotOnAir,
        TitleRejection::OnProgram => Msg::TitleRejOnProgram,
        TitleRejection::OnMultipleOverlays => Msg::TitleRejMultipleOverlays,
        TitleRejection::Locked => Msg::TitleRejLocked,
        TitleRejection::NotPermitted => Msg::TitleRejNotPermitted,
        TitleRejection::RevisionExhausted => Msg::TitleRejRevisionExhausted,
        TitleRejection::Other => Msg::TitleRejOther,
    }
}

/// The localized refusal banner for a title command.
#[must_use]
pub fn rejected_text(l: Locale, reason: TitleRejection) -> String {
    l.format(
        Msg::TitleRejectedBanner,
        &[("reason", Arg::Str(l.text(rejection_label(reason))))],
    )
}

/// The localized validation message for a title field error.
#[must_use]
pub fn field_error_text(l: Locale, error: FieldError) -> String {
    let max = |msg, max_chars: usize| {
        l.format(
            msg,
            &[(
                "max",
                Arg::Count(u64::try_from(max_chars).unwrap_or(u64::MAX)),
            )],
        )
    };
    match error {
        FieldError::TextTooLong { max_chars } => max(Msg::FieldErrTextTooLong, max_chars),
        FieldError::InvalidNumber => l.text(Msg::FieldErrNumber).to_owned(),
        FieldError::InvalidColor => l.text(Msg::FieldErrColor).to_owned(),
        FieldError::EmptyImageAsset => l.text(Msg::FieldErrEmptyImage).to_owned(),
        FieldError::ImageAssetTooLong { max_chars } => max(Msg::FieldErrImageTooLong, max_chars),
        FieldError::TypeMismatch { expected, actual } => l.format(
            Msg::FieldErrTypeMismatch,
            &[
                (
                    "expected",
                    Arg::Str(&l.text(field_type_label(expected)).to_lowercase()),
                ),
                (
                    "actual",
                    Arg::Str(&l.text(field_type_label(actual)).to_lowercase()),
                ),
            ],
        ),
        FieldError::FieldRemoved => l.text(Msg::FieldErrRemoved).to_owned(),
    }
}

/// The operator's name for a title: its input name as the input bank shows
/// it, else the template name the daemon reports.
#[must_use]
pub fn title_display_name(
    l: Locale,
    view: Option<&ClientView>,
    title: InputId,
    template: &str,
) -> String {
    let Some(view) = view.filter(|view| view.inputs.contains(&title)) else {
        return template.to_owned();
    };
    view.inputs
        .iter()
        .position(|candidate| *candidate == title)
        .and_then(|index| view.input_names.get(index).cloned())
        .unwrap_or_else(|| {
            l.format(
                Msg::InputFallbackName,
                &[("input", Arg::Str(&title.to_string()))],
            )
        })
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use super::*;
    use crate::i18n::Language;

    const ES: Locale = Locale::new(Language::Spanish);

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    #[test]
    fn labels_reasons_rejections_and_errors_are_localized() {
        let types = |l: Locale| {
            [
                FieldType::Text,
                FieldType::Number,
                FieldType::Color,
                FieldType::Image,
            ]
            .map(|field_type| l.text(field_type_label(field_type)))
        };
        assert_eq!(
            types(Locale::ENGLISH),
            ["TEXT", "NUMBER", "COLOUR", "IMAGE"]
        );
        assert_eq!(types(ES), ["TEXTO", "NÚMERO", "COLOR", "IMAGEN"]);
        let operations = |l: Locale| TitleOperation::ALL.map(|op| l.text(operation_label(op).0));
        assert_eq!(
            operations(Locale::ENGLISH),
            ["Save", "Take", "Update live", "Off air"]
        );
        assert_eq!(
            operations(ES),
            ["Guardar", "Tomar", "Actualizar en vivo", "Retirar del aire"]
        );
        assert_eq!(
            rejected_text(Locale::ENGLISH, TitleRejection::OnProgram),
            "Refused: the title is on Program; switch Program away instead"
        );
        assert_eq!(
            rejected_text(ES, TitleRejection::Locked),
            "Rechazado: el proyecto o el título está bloqueado para edición"
        );
        assert_eq!(
            field_error_text(
                Locale::ENGLISH,
                FieldError::TextTooLong { max_chars: 1_024 }
            ),
            "Text is longer than 1,024 characters."
        );
        assert_eq!(
            field_error_text(ES, FieldError::InvalidColor),
            "Introduzca un color como #RRGGBB o #RRGGBBAA."
        );
        assert_eq!(
            field_error_text(
                ES,
                FieldError::TypeMismatch {
                    expected: FieldType::Number,
                    actual: FieldType::Text,
                }
            ),
            "Este campo admite número, no texto."
        );
        assert_eq!(location_text(ES, TitleLocation::Overlay(2)), "en O2");
        assert_eq!(
            location_text(Locale::ENGLISH, TitleLocation::Program),
            "on Program"
        );
        assert_eq!(
            rejection_label(TitleRejection::NotPermitted),
            Msg::TitleRejNotPermitted
        );
    }

    #[test]
    fn a_title_without_a_view_uses_its_template_name() {
        let title = input(1);
        assert_eq!(
            title_display_name(Locale::ENGLISH, None, title, "Lower third"),
            "Lower third"
        );
        assert_eq!(title_location(None, title), None);
        assert_eq!(view_channel_busy(None, 2, title), None);
    }
}
