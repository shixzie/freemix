//! Transient toast notifications for command rejections, notices, and
//! terminally uncertain commands.
//!
//! The bounded toast state machine lives in [`fm_ui_model::toast_queue`];
//! this module adapts frame-state observation to it while keeping the
//! existing toast types and constants re-exported for the shell.

use core::ops::{Deref, DerefMut};

use crate::StudioUiState;
#[cfg(test)]
use crate::TerminalUncertaintyNotice;
#[cfg(test)]
use crate::l10n::Locale;
pub(crate) use fm_ui_model::chrome_presentation::localize_notice;
#[cfg(test)]
pub(crate) use fm_ui_model::toast_queue::{
    ERROR_TOAST_MS, NOTICE_TOAST_MS, SUCCESS_TOAST_MS, TOAST_CAPACITY,
};
pub(crate) use fm_ui_model::toast_queue::{Toast, ToastKind};

/// Bounded toast queue plus the messages already announced.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ToastQueue(pub(crate) fm_ui_model::toast_queue::ToastQueue);

impl Deref for ToastQueue {
    type Target = fm_ui_model::toast_queue::ToastQueue;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for ToastQueue {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl ToastQueue {
    /// A queue that words its own messages in `locale`.
    #[cfg(test)]
    pub(crate) fn with_locale(locale: Locale) -> Self {
        Self(fm_ui_model::toast_queue::ToastQueue::with_locale(locale))
    }

    /// Observes `state`'s current messages and announces what is new.
    pub(crate) fn observe(&mut self, state: &StudioUiState) {
        let observation = fm_ui_model::toast_queue::ToastObservation {
            connection_status: state.connection_status,
            error: state.error.as_deref(),
            notice: state.notice.as_deref(),
            external_notice: state.external_notice.as_deref(),
            terminal_uncertainties: &state.terminal_uncertainties,
            command_refusals: &state.command_refusals,
            view: state.view.as_ref(),
        };
        self.0.observe(&observation);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StudioConnectionStatus;

    fn state() -> StudioUiState {
        StudioUiState::new(StudioConnectionStatus::Ready)
    }

    #[test]
    fn new_messages_are_announced_once() {
        let mut queue = ToastQueue::default();
        let mut state = state();
        queue.observe(&state);
        assert!(queue.is_empty());
        state.error = Some("Command rejected (stale): revision moved".to_owned());
        queue.observe(&state);
        queue.observe(&state);
        assert_eq!(queue.iter().count(), 1);
        assert_eq!(queue.iter().next().unwrap().kind, ToastKind::Error);
        // Clearing and reappearing announces again.
        state.error = None;
        queue.observe(&state);
        state.error = Some("Command rejected (stale): revision moved".to_owned());
        queue.observe(&state);
        assert_eq!(queue.iter().count(), 2);
    }

    /// The notice of a rejected command, as the worker builds it.
    fn refused(
        id: &str,
        code: &str,
        message: &str,
        issue: Option<&str>,
        reason: Option<fm_protocol::RefusalReason>,
    ) -> crate::CommandRefusalNotice {
        crate::CommandRefusalNotice::from_result(&fm_protocol::CommandResult::Rejected {
            id: id.to_owned(),
            code: code.to_owned(),
            message: message.to_owned(),
            fields: issue
                .map(|issue| fm_protocol::FieldIssue {
                    field: "url".to_owned(),
                    code: issue.to_owned(),
                    message: message.to_owned(),
                })
                .into_iter()
                .collect(),
            current_revision: 1,
            retryable: false,
            reason,
        })
        .unwrap()
    }

    fn scene_layer_refusal(id: &str) -> crate::CommandRefusalNotice {
        use fm_protocol::{InputUse, RefusalReason};
        refused(
            id,
            "conflict",
            "input 1 cannot be removed: it is a layer source of scene 100",
            None,
            Some(RefusalReason::InputInUse {
                input: 1,
                usage: InputUse::SceneLayer { scene: 100 },
            }),
        )
    }

    const SCENE_LAYER_ES: &str = "Comando rechazado: «Entrada 1» es una fuente \
                                  de capa de la escena 100. Quite esa capa de la escena primero.";

    fn spanish_queue() -> ToastQueue {
        ToastQueue::with_locale(Locale::new(fm_ui_model::i18n::Language::Spanish))
    }

    #[test]
    fn typed_refusals_toast_in_the_console_language_instead_of_daemon_english() {
        let mut queue = spanish_queue();
        let mut state = state();
        let refusal = scene_layer_refusal("c-1");
        state.error = Some(refusal.error.clone());
        state.command_refusals = vec![refusal];
        queue.observe(&state);
        queue.observe(&state);
        let toasts = queue.iter().collect::<Vec<_>>();
        assert_eq!(toasts.len(), 1, "{toasts:?}");
        assert_eq!(toasts[0].kind, ToastKind::Error);
        assert_eq!(toasts[0].message, SCENE_LAYER_ES);
        // The status bar words it the same way.
        let (status, _) = crate::chrome::status_message(queue.locale, &state);
        assert!(status.contains("es una fuente de capa"), "{status}");
        assert!(!status.contains("layer source"), "{status}");

        // A refusal without a typed reason falls back to the daemon's text.
        let boom = refused("c-2", "internal", "boom", None, None);
        state.error = Some(boom.error.clone());
        state.command_refusals = vec![boom];
        queue.observe(&state);
        assert_eq!(queue.iter().count(), 2);
        assert_eq!(
            queue.iter().last().unwrap().message,
            "Command rejected (internal): boom"
        );
    }

    #[test]
    fn two_refusals_before_one_frame_each_show_their_own_text() {
        // The worker published a typed refusal and then an untyped one
        // before the UI's next frame: the mailbox queues both, and the
        // error is the second's.
        let mut queue = spanish_queue();
        let mut state = state();
        let first = scene_layer_refusal("c-1");
        let second = refused("c-2", "internal", "disk full", None, None);
        state.error = Some(second.error.clone());
        state.command_refusals = vec![first, second];
        queue.observe(&state);
        let messages = queue
            .iter()
            .map(|toast| toast.message.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            messages,
            [SCENE_LAYER_ES, "Command rejected (internal): disk full"]
        );
        // The status bar shows the current (second) error, not the first
        // refusal's wording.
        let (status, _) = crate::chrome::status_message(queue.locale, &state);
        assert!(status.contains("disk full"), "{status}");
        assert!(!status.contains("fuente de capa"), "{status}");

        // Two typed refusals: both worded, in order.
        let mut queue = spanish_queue();
        let third = scene_layer_refusal("c-3");
        let fourth = refused(
            "c-4",
            "conflict",
            "too many grades",
            None,
            Some(fm_protocol::RefusalReason::bounds("grades", 64)),
        );
        state.error = Some(fourth.error.clone());
        state.command_refusals = vec![third, fourth];
        queue.observe(&state);
        let messages = queue
            .iter()
            .map(|toast| toast.message.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            messages,
            [
                SCENE_LAYER_ES,
                "Comando rechazado: Correcciones de color: el límite es 64."
            ]
        );
    }

    #[test]
    fn a_typed_refusal_keeps_the_text_joined_onto_its_error() {
        let mut queue = spanish_queue();
        let mut state = state();
        let refusal = scene_layer_refusal("c-1");
        state.error = Some(format!(
            "{}; Recording to /media/a failed; Rejected 2 command(s): Studio deferred command \
             queue reached capacity 64",
            refusal.error
        ));
        state.command_refusals = vec![refusal];
        queue.observe(&state);
        queue.observe(&state);
        let toasts = queue.iter().collect::<Vec<_>>();
        assert_eq!(toasts.len(), 1, "{toasts:?}");
        assert_eq!(
            toasts[0].message,
            format!(
                "{SCENE_LAYER_ES}; Recording to /media/a failed; Rejected 2 command(s): Studio \
                 deferred command queue reached capacity 64"
            )
        );
        let (status, _) = crate::chrome::status_message(queue.locale, &state);
        assert!(status.contains("es una fuente de capa"), "{status}");
        assert!(status.contains("Recording to /media/a failed"), "{status}");
        assert!(status.contains("Rejected 2 command(s)"), "{status}");
        assert!(!status.contains("layer source"), "{status}");
    }

    #[test]
    fn an_acknowledged_refusal_still_shows_the_rest_of_its_error() {
        let mut queue = spanish_queue();
        let mut state = state();
        let refusal = scene_layer_refusal("c-1");
        state.error = Some(format!("{}; Recording to /media/a failed", refusal.error));
        state.command_refusals = vec![refusal];
        queue.acknowledge_refusal(Some("c-1"));
        queue.observe(&state);
        let messages = queue
            .iter()
            .map(|toast| toast.message.as_str())
            .collect::<Vec<_>>();
        assert_eq!(messages, ["Recording to /media/a failed"]);
    }

    #[test]
    fn an_unsupported_scheme_is_named_in_the_console_language() {
        let mut queue = spanish_queue();
        let mut state = state();
        let refusal = refused(
            "c-1",
            "invalid_command",
            "unsupported scheme (allowed: rtsp, rtp, udp, tcp, http, https, hls, rtmp, rtmps, srt)",
            Some("unsupported_scheme"),
            None,
        );
        state.error = Some(refusal.error.clone());
        state.command_refusals = vec![refusal.clone()];
        queue.observe(&state);
        assert_eq!(
            queue.iter().next().unwrap().message,
            "Comando rechazado: esquema no admitido (admitidos: rtsp, rtp, \
             udp, tcp, http, https, hls, rtmp, rtmps, srt)"
        );
        assert_eq!(
            refusal.text(Locale::ENGLISH, None),
            "Command refused: unsupported scheme (allowed: rtsp, rtp, udp, \
             tcp, http, https, hls, rtmp, rtmps, srt)"
        );
    }

    #[test]
    fn a_refusal_line_is_found_anywhere_in_a_joined_error() {
        let refusal = refused("c-1", "internal", "a; b", None, None);
        let line = refusal.error.clone();
        assert_eq!(refusal.remainder_of(&line), Some(None));
        assert_eq!(
            refusal.remainder_of(&format!("{line}; tail")),
            Some(Some("tail".to_owned()))
        );
        assert_eq!(
            refusal.remainder_of(&format!("head; {line}; tail")),
            Some(Some("head; tail".to_owned()))
        );
        assert_eq!(refusal.remainder_of("something else"), None);
    }

    #[test]
    fn connection_errors_are_not_toasted_while_not_ready() {
        let mut queue = ToastQueue::default();
        let mut state = StudioUiState::new(StudioConnectionStatus::Backoff);
        state.error = Some("Reconnect failed; attempt 2".to_owned());
        queue.observe(&state);
        assert!(queue.is_empty());
        // The same message is not replayed once the console becomes Ready.
        state.connection_status = StudioConnectionStatus::Ready;
        queue.observe(&state);
        assert!(queue.is_empty());
        state.terminal_uncertainties = vec![TerminalUncertaintyNotice {
            command_id: "c".to_owned(),
            received_command_id: "r".to_owned(),
        }];
        state.connection_status = StudioConnectionStatus::Backoff;
        queue.observe(&state);
        assert_eq!(queue.iter().count(), 1);
    }

    #[test]
    fn uncertainties_are_announced_per_command() {
        let mut queue = ToastQueue::default();
        let mut state = state();
        let notice = |id: &str| TerminalUncertaintyNotice {
            command_id: id.to_owned(),
            received_command_id: format!("r-{id}"),
        };
        state.terminal_uncertainties = vec![notice("a")];
        queue.observe(&state);
        state.terminal_uncertainties = vec![notice("a"), notice("b")];
        queue.observe(&state);
        let toasts: Vec<_> = queue.iter().collect();
        assert_eq!(toasts.len(), 2);
        assert!(toasts[1].message.contains("Command b"));
        assert_eq!(toasts[1].kind, ToastKind::Uncertain);
    }

    #[test]
    fn queue_is_bounded_and_expires_by_frame_time() {
        let mut queue = ToastQueue::default();
        for index in 0..6 {
            queue.push(ToastKind::Notice, format!("n{index}"));
        }
        let messages: Vec<_> = queue.iter().map(|toast| toast.message.as_str()).collect();
        assert_eq!(messages, ["n2", "n3", "n4", "n5"]);
        queue.push(ToastKind::Error, "e".to_owned());
        queue.tick(NOTICE_TOAST_MS - 1);
        assert_eq!(queue.iter().count(), TOAST_CAPACITY);
        queue.tick(1);
        let remaining: Vec<_> = queue.iter().map(|toast| toast.kind).collect();
        assert_eq!(remaining, [ToastKind::Error]);
        queue.tick(ERROR_TOAST_MS);
        assert!(queue.is_empty());
    }

    #[test]
    fn queued_command_notices_update_one_toast() {
        let mut queue = ToastQueue::default();
        let mut state = state();
        for count in 1..=5 {
            state.notice = Some(format!("Queued {count} command(s) in operator FIFO"));
            queue.observe(&state);
            queue.tick(400);
        }
        let toasts: Vec<_> = queue.iter().collect();
        assert_eq!(toasts.len(), 1, "rapid clicks share one toast");
        assert_eq!(toasts[0].message, "Queued 5 command(s) in operator FIFO");
        // The latest count restarts the lifetime.
        assert_eq!(toasts[0].remaining_ms, NOTICE_TOAST_MS - 400);
        // Other notices still stack beside it.
        state.notice = Some("OSC malformed=1 rejected=0 overflow=0".to_owned());
        queue.observe(&state);
        assert_eq!(queue.iter().count(), 2);
        // Once the queued toast expires a new count raises a fresh one.
        queue.tick(NOTICE_TOAST_MS);
        state.notice = Some("Queued 1 command(s) in operator FIFO".to_owned());
        queue.observe(&state);
        assert_eq!(queue.iter().count(), 1);
    }

    #[test]
    fn keyed_toasts_are_replaced_in_place() {
        let mut queue = ToastQueue::default();
        queue.push(ToastKind::Notice, "first".to_owned());
        queue.upsert("add-7", ToastKind::Pending, "Adding Bars 1…".to_owned());
        queue.push(ToastKind::Notice, "last".to_owned());
        queue.tick(1_000);
        queue.upsert("add-7", ToastKind::Success, "Added Bars 1".to_owned());
        let toasts: Vec<_> = queue
            .iter()
            .map(|toast| (toast.kind, toast.message.as_str()))
            .collect();
        assert_eq!(
            toasts,
            [
                (ToastKind::Notice, "first"),
                (ToastKind::Success, "Added Bars 1"),
                (ToastKind::Notice, "last"),
            ]
        );
        let replaced = queue.iter().nth(1).unwrap();
        assert_eq!(replaced.remaining_ms, SUCCESS_TOAST_MS);
        assert_eq!(replaced.lifetime_ms, SUCCESS_TOAST_MS);
    }

    #[test]
    fn acknowledged_errors_are_not_toasted_again() {
        let mut queue = ToastQueue::default();
        let mut state = state();
        state.error = Some("Command rejected (conflict): in use".to_owned());
        queue.acknowledge_error(state.error.as_deref());
        queue.observe(&state);
        assert!(queue.is_empty());
    }

    #[test]
    fn queued_notices_are_reworded_with_plurals() {
        use fm_ui_model::i18n::Language;
        let spanish = Locale::new(Language::Spanish);
        let notice = |count: u32| format!("Queued {count} command(s) in operator FIFO");
        assert_eq!(
            localize_notice(Locale::ENGLISH, &notice(1)),
            "1 command queued in the operator FIFO"
        );
        assert_eq!(
            localize_notice(Locale::ENGLISH, &notice(1_200)),
            "1,200 commands queued in the operator FIFO"
        );
        assert_eq!(
            localize_notice(spanish, &notice(2)),
            "2 comandos en la cola del operador"
        );
        assert_eq!(
            localize_notice(spanish, "OSC receive failed"),
            "OSC receive failed"
        );
    }

    #[test]
    fn uncertainty_toasts_use_the_queue_locale() {
        let mut queue = ToastQueue::with_locale(Locale::new(fm_ui_model::i18n::Language::Spanish));
        let mut state = state();
        state.terminal_uncertainties = vec![TerminalUncertaintyNotice {
            command_id: "c1".to_owned(),
            received_command_id: "r1".to_owned(),
        }];
        queue.observe(&state);
        assert_eq!(
            queue.iter().next().unwrap().message,
            "El comando c1 pudo aplicarse o no (recibo del servidor r1). Revise Programa antes de reintentar."
        );
    }

    #[test]
    fn dismissal_removes_one_toast() {
        let mut queue = ToastQueue::default();
        queue.push(ToastKind::Notice, "a".to_owned());
        queue.push(ToastKind::Notice, "b".to_owned());
        let first = queue.iter().next().unwrap().id;
        queue.dismiss(first);
        assert_eq!(
            queue
                .iter()
                .map(|toast| toast.message.as_str())
                .collect::<Vec<_>>(),
            ["b"]
        );
    }
}
