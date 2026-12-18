//! Script fault detail presentation.
//!
//! Refused script runs and deferred script/cue faults carry an English
//! server message plus an optional typed reason. These helpers recover the
//! refused action's own reason from a stop message and word a fault detail
//! in the console language, falling back to the server's message.

use fm_protocol::{FaultDetail, RefusalReason};

use crate::ClientView;
use crate::i18n::{Arg, Locale, Msg, refusal_reason_text};

/// The reason in a refused run's English refusal text
/// (`script 3 stopped at line 4:1: action refused: <reason>`), if any.
#[must_use]
pub fn failure_detail(message: &str) -> Option<String> {
    let (_, stop) = message.split_once(" stopped at ")?;
    let mut parts = stop.splitn(3, ": ");
    let (_at, _kind) = (parts.next()?, parts.next()?);
    let detail = parts.next()?.trim();
    (!detail.is_empty()).then(|| detail.to_owned())
}

/// "The server said: …" for the refusal that ended a deferred script part
/// or cue action (Protocol 2.63): a typed reason worded in the console
/// language, else the server's English message. A `script_failed` reason
/// (a cue's script step) says less than its message, which names the
/// script's refused action, so the message is shown for it.
#[must_use]
pub fn fault_detail_text(l: Locale, view: Option<&ClientView>, detail: &FaultDetail) -> String {
    let text = match &detail.reason {
        Some(reason) if !matches!(reason, RefusalReason::ScriptFailed { .. }) => {
            let names = |input: u128| {
                let input = fm_types::InputId::new(core::num::NonZeroU128::new(input)?);
                let view = view?;
                view.inputs
                    .iter()
                    .position(|candidate| *candidate == input)
                    .and_then(|index| view.input_names.get(index).cloned())
            };
            refusal_reason_text(l, reason, &names)
        }
        _ => detail.message.clone(),
    };
    l.format(Msg::ScriptFailureDetail, &[("detail", Arg::Str(&text))])
}

#[cfg(test)]
mod tests {
    use fm_protocol::ScriptFailureKind;

    use super::*;
    use crate::i18n::Language;

    #[test]
    fn a_refused_run_keeps_the_actions_reason() {
        assert_eq!(
            failure_detail(
                "script 3 stopped at line 4:1: action refused: the show has no input \"Sponsor Loop\""
            )
            .as_deref(),
            Some("the show has no input \"Sponsor Loop\"")
        );
        assert_eq!(
            failure_detail("run: script stopped at line 2, column 1"),
            None
        );
        assert_eq!(failure_detail("unrelated refusal"), None);
        assert_eq!(
            failure_detail("script 1 stopped at line 1:1: action refused:   "),
            None
        );
    }

    #[test]
    fn a_deferred_faults_typed_reason_is_worded_in_the_console_language() {
        let detail = FaultDetail {
            reason: Some(RefusalReason::StingerRealizing { slot: 3 }),
            message: "Stinger slot 3 has not finished realizing".into(),
        };
        assert_eq!(
            fault_detail_text(Locale::ENGLISH, None, &detail),
            "The server said: Stinger 3 is still being prepared; try again in a moment."
        );
        let spanish = Locale::new(Language::Spanish);
        let text = fault_detail_text(spanish, None, &detail);
        assert!(text.contains("El Stinger 3"), "{text}");
        // A script failure's message names the refused action; it is shown.
        let detail = FaultDetail {
            reason: Some(RefusalReason::ScriptFailed {
                failure: ScriptFailureKind::Refused,
                line: 1,
                column: 1,
            }),
            message: "script 6 stopped at line 1:1: action refused: no input 9".into(),
        };
        assert_eq!(
            fault_detail_text(Locale::ENGLISH, None, &detail),
            "The server said: script 6 stopped at line 1:1: action refused: no input 9"
        );
    }
}
