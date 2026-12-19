//! Toolkit-free transient toast queue.
//!
//! Toasts announce a state message (an error, notice, terminal uncertainty,
//! pending command or confirmed outcome) when it first appears, replace keyed
//! toasts in place, age by frame time, and keep a bounded queue. Observation
//! is explicit over a snapshot of the UI state so every shell announces the
//! same messages and words command refusals in the operator's language.

use std::collections::VecDeque;

use crate::ClientView;
use crate::chrome_presentation::notice_key;
use crate::edit_history::CommandRefusalNotice;
use crate::i18n::{Arg, Locale, Msg};
use crate::switching::StudioConnectionStatus;

/// Maximum toasts shown at once; the oldest is dropped first.
pub const TOAST_CAPACITY: usize = 4;
/// Lifetime of an informational notice.
pub const NOTICE_TOAST_MS: u32 = 5_000;
/// Lifetime of an error such as a command rejection.
pub const ERROR_TOAST_MS: u32 = 8_000;
/// Lifetime of a terminal-uncertainty notice.
pub const UNCERTAIN_TOAST_MS: u32 = 10_000;
/// Lifetime of a pending-command toast; its outcome normally replaces it
/// much sooner.
pub const PENDING_TOAST_MS: u32 = 20_000;
/// Lifetime of a confirmed-outcome toast.
pub const SUCCESS_TOAST_MS: u32 = 5_000;
/// Most refused command ids remembered as already announced.
const SEEN_REFUSALS: usize = 64;

/// Owned render input for a terminally uncertain command.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TerminalUncertaintyNotice {
    pub command_id: String,
    pub received_command_id: String,
}

/// Severity of one toast.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToastKind {
    Notice,
    Error,
    Uncertain,
    /// A command was sent and its outcome is not known yet.
    Pending,
    /// A command's effect was confirmed by replicated state.
    Success,
}

impl ToastKind {
    const fn lifetime_ms(self) -> u32 {
        match self {
            Self::Notice => NOTICE_TOAST_MS,
            Self::Error => ERROR_TOAST_MS,
            Self::Uncertain => UNCERTAIN_TOAST_MS,
            Self::Pending => PENDING_TOAST_MS,
            Self::Success => SUCCESS_TOAST_MS,
        }
    }

    /// English title used by the drawing shell for this toast severity.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Notice => Msg::ToastNotice.en(),
            Self::Error => Msg::ToastError.en(),
            Self::Uncertain => Msg::ToastUncertain.en(),
            Self::Pending => Msg::Pending.en(),
            Self::Success => Msg::ToastDone.en(),
        }
    }
}

/// One visible toast.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Toast {
    pub kind: ToastKind,
    pub message: String,
    pub remaining_ms: u32,
    pub lifetime_ms: u32,
    pub id: u64,
    /// Toasts with the same key replace each other in place.
    pub key: Option<String>,
    /// Shown on hover: details kept out of the message, such as a
    /// refusal's stable reason code.
    pub detail: Option<String>,
}

/// What one frame's UI state contains for toast observation.
#[derive(Clone, Copy, Debug)]
pub struct ToastObservation<'a> {
    pub connection_status: StudioConnectionStatus,
    pub error: Option<&'a str>,
    pub notice: Option<&'a str>,
    pub external_notice: Option<&'a str>,
    pub terminal_uncertainties: &'a [TerminalUncertaintyNotice],
    pub command_refusals: &'a [CommandRefusalNotice],
    pub view: Option<&'a ClientView>,
}

/// Bounded toast queue plus the messages already announced.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ToastQueue {
    toasts: VecDeque<Toast>,
    seen_error: Option<String>,
    /// Command ids of the refusals already announced, oldest first.
    seen_refusals: VecDeque<String>,
    /// Command ids whose refusal another toast (the input catalogue's)
    /// already words.
    acknowledged_refusals: VecDeque<String>,
    seen_notice: Option<String>,
    seen_external_notice: Option<String>,
    seen_uncertainties: Vec<TerminalUncertaintyNotice>,
    next_id: u64,
    /// Language of the messages this queue words itself.
    pub locale: Locale,
}

impl ToastQueue {
    /// An empty queue that words its own messages in `locale`.
    #[must_use]
    pub fn with_locale(locale: Locale) -> Self {
        Self {
            locale,
            ..Self::default()
        }
    }

    /// Pushes one toast, dropping the oldest when the queue is full.
    pub fn push(&mut self, kind: ToastKind, message: String) {
        self.push_keyed(None, kind, message, None);
    }

    /// Replaces the toast with `key` in place (new kind, message, and a full
    /// lifetime), or pushes a new keyed toast when none is visible.
    pub fn upsert(&mut self, key: &str, kind: ToastKind, message: String) {
        self.upsert_detailed(key, kind, message, None);
    }

    /// [`Self::upsert`] with a hover `detail`.
    pub fn upsert_detailed(
        &mut self,
        key: &str,
        kind: ToastKind,
        message: String,
        detail: Option<String>,
    ) {
        if let Some(toast) = self
            .toasts
            .iter_mut()
            .find(|toast| toast.key.as_deref() == Some(key))
        {
            let lifetime_ms = kind.lifetime_ms();
            toast.kind = kind;
            toast.message = message;
            toast.detail = detail;
            toast.remaining_ms = lifetime_ms;
            toast.lifetime_ms = lifetime_ms;
            return;
        }
        self.push_keyed(Some(key.to_owned()), kind, message, detail);
    }

    /// Marks the current error as already announced, so a message another
    /// toast already explains (a refused input add or removal) is not
    /// toasted twice.
    pub fn acknowledge_error(&mut self, error: Option<&str>) {
        self.seen_error = error.map(str::to_owned);
    }

    /// Marks the refusal of `command_id` as already worded (by the input
    /// catalogue's own refusal toast); error text joined onto it is still
    /// announced.
    pub fn acknowledge_refusal(&mut self, command_id: Option<&str>) {
        if let Some(command_id) = command_id {
            remember(&mut self.acknowledged_refusals, command_id);
        }
    }

    fn push_keyed(
        &mut self,
        key: Option<String>,
        kind: ToastKind,
        message: String,
        detail: Option<String>,
    ) {
        if self.toasts.len() == TOAST_CAPACITY {
            self.toasts.pop_front();
        }
        let lifetime_ms = kind.lifetime_ms();
        self.toasts.push_back(Toast {
            kind,
            message,
            remaining_ms: lifetime_ms,
            lifetime_ms,
            id: self.next_id,
            key,
            detail,
        });
        self.next_id = self.next_id.wrapping_add(1);
    }

    /// Announces messages that are new since the previous frame.
    ///
    /// A message that stays in the state is announced once; when it clears and
    /// later reappears it is announced again. Errors and notices are toasted
    /// only while the console is ready: during connection loss the centered
    /// connection card and the status bar already carry them, and one toast
    /// per reconnect attempt would bury the console.
    pub fn observe(&mut self, state: &ToastObservation<'_>) {
        let ready = state.connection_status.controls_enabled();
        self.observe_refusals(state, ready);
        if let Some(error) = announce(&mut self.seen_error, state.error)
            && ready
        {
            self.push(ToastKind::Error, error);
        }
        if let Some(notice) = announce(&mut self.seen_notice, state.notice)
            && ready
        {
            match notice_key(&notice) {
                Some(key) => self.upsert(key, ToastKind::Notice, notice),
                None => self.push(ToastKind::Notice, notice),
            }
        }
        if let Some(notice) = announce(&mut self.seen_external_notice, state.external_notice)
            && ready
        {
            self.push(ToastKind::Notice, notice);
        }
        let fresh: Vec<_> = state
            .terminal_uncertainties
            .iter()
            .filter(|notice| !self.seen_uncertainties.contains(notice))
            .cloned()
            .collect();
        self.seen_uncertainties = state.terminal_uncertainties.to_vec();
        for notice in fresh {
            self.push(
                ToastKind::Uncertain,
                self.locale.format(
                    Msg::ToastUncertainCommand,
                    &[
                        ("command", Arg::Str(&notice.command_id)),
                        ("receipt", Arg::Str(&notice.received_command_id)),
                    ],
                ),
            );
        }
    }

    /// Announces each new command refusal with its own text, in arrival
    /// order: worded in the console language when it can be, else the
    /// worker's English line. The refusal whose line the current error
    /// holds also carries whatever else that error says, and the error is
    /// then announced.
    fn observe_refusals(&mut self, state: &ToastObservation<'_>, ready: bool) {
        let error = state.error;
        let error_is_new = self.seen_error.as_deref() != error;
        let mut explained = false;
        for refusal in state.command_refusals {
            if self.seen_refusals.contains(&refusal.command_id) {
                continue;
            }
            remember(&mut self.seen_refusals, &refusal.command_id);
            let remainder = error.and_then(|error| refusal.remainder_of(error));
            explained |= remainder.is_some();
            if !ready {
                continue;
            }
            let own = (!self.acknowledged_refusals.contains(&refusal.command_id))
                .then(|| refusal.toast_text(self.locale, state.view));
            let detail = own
                .as_ref()
                .map(|_| crate::i18n::refusal_code_detail(self.locale, refusal.reason_code()));
            let rest = remainder.flatten().filter(|_| error_is_new);
            let message = match (own, rest) {
                (Some(own), Some(rest)) => Some(format!("{own}; {rest}")),
                (own, rest) => own.or(rest),
            };
            if let Some(message) = message {
                self.push_keyed(None, ToastKind::Error, message, detail);
            }
        }
        if explained {
            self.seen_error = state.error.map(str::to_owned);
        }
    }

    /// Ages every toast by `dt_ms` and drops expired ones.
    pub fn tick(&mut self, dt_ms: u32) {
        for toast in &mut self.toasts {
            toast.remaining_ms = toast.remaining_ms.saturating_sub(dt_ms);
        }
        self.toasts.retain(|toast| toast.remaining_ms > 0);
    }

    /// Removes one toast by ID (operator dismissal).
    pub fn dismiss(&mut self, id: u64) {
        self.toasts.retain(|toast| toast.id != id);
    }

    /// Visible toasts, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &Toast> {
        self.toasts.iter()
    }

    /// Whether no toast is visible.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.toasts.is_empty()
    }
}

/// Remembers `id` in a bounded most-recent list.
fn remember(seen: &mut VecDeque<String>, id: &str) {
    if seen.iter().any(|seen| seen == id) {
        return;
    }
    if seen.len() == SEEN_REFUSALS {
        seen.pop_front();
    }
    seen.push_back(id.to_owned());
}

/// Returns the current message when it differs from the last announced one.
fn announce(seen: &mut Option<String>, current: Option<&str>) -> Option<String> {
    if seen.as_deref() == current {
        return None;
    }
    seen.clone_from(&current.map(str::to_owned));
    current.map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use fm_protocol::RefusalReason;

    use super::*;
    use crate::i18n::Language;

    fn observation<'a>(
        connection_status: StudioConnectionStatus,
        error: Option<&'a str>,
        notice: Option<&'a str>,
        terminal_uncertainties: &'a [TerminalUncertaintyNotice],
        command_refusals: &'a [CommandRefusalNotice],
    ) -> ToastObservation<'a> {
        ToastObservation {
            connection_status,
            error,
            notice,
            external_notice: None,
            terminal_uncertainties,
            command_refusals,
            view: None,
        }
    }

    #[test]
    fn queue_is_bounded_ages_replaces_and_dismisses() {
        let mut queue = ToastQueue::default();
        for index in 0..6 {
            queue.push(ToastKind::Notice, format!("n{index}"));
        }
        assert_eq!(
            queue
                .iter()
                .map(|toast| toast.message.as_str())
                .collect::<Vec<_>>(),
            ["n2", "n3", "n4", "n5"]
        );
        queue.push(ToastKind::Error, "e".to_owned());
        queue.tick(NOTICE_TOAST_MS - 1);
        assert_eq!(queue.iter().count(), TOAST_CAPACITY);
        queue.tick(1);
        assert_eq!(
            queue.iter().map(|toast| toast.kind).collect::<Vec<_>>(),
            [ToastKind::Error]
        );
        queue.tick(ERROR_TOAST_MS);
        assert!(queue.is_empty());

        queue.push(ToastKind::Notice, "first".to_owned());
        queue.upsert("add-7", ToastKind::Pending, "Adding Bars 1…".to_owned());
        queue.push(ToastKind::Notice, "last".to_owned());
        queue.tick(1_000);
        queue.upsert("add-7", ToastKind::Success, "Added Bars 1".to_owned());
        let replaced = queue.iter().nth(1).unwrap();
        assert_eq!(replaced.kind, ToastKind::Success);
        assert_eq!(replaced.remaining_ms, SUCCESS_TOAST_MS);
        assert_eq!(replaced.lifetime_ms, SUCCESS_TOAST_MS);
        let first = queue.iter().next().unwrap().id;
        queue.dismiss(first);
        assert_eq!(queue.iter().count(), 2);
    }

    #[test]
    fn observation_announces_new_messages_once_and_skips_until_ready() {
        let mut queue = ToastQueue::default();
        let uncertainties = [TerminalUncertaintyNotice {
            command_id: "c1".to_owned(),
            received_command_id: "r1".to_owned(),
        }];
        let not_ready = observation(
            StudioConnectionStatus::Backoff,
            Some("Reconnect failed; attempt 2"),
            Some("queued"),
            &uncertainties,
            &[],
        );
        queue.observe(&not_ready);
        assert_eq!(queue.iter().count(), 1, "uncertainties still announce");
        assert_eq!(queue.iter().next().unwrap().kind, ToastKind::Uncertain);

        let ready = observation(
            StudioConnectionStatus::Ready,
            Some("boom"),
            Some("Queued 1 command(s) in operator FIFO"),
            &uncertainties,
            &[],
        );
        queue.observe(&ready);
        queue.observe(&ready);
        assert_eq!(queue.iter().count(), 3, "error, notice, uncertainty");
        let messages = queue
            .iter()
            .map(|toast| toast.message.as_str())
            .collect::<Vec<_>>();
        assert_eq!(messages[1], "boom");
        assert_eq!(messages[2], "Queued 1 command(s) in operator FIFO");

        let queued = observation(
            StudioConnectionStatus::Ready,
            Some("boom"),
            Some("Queued 3 command(s) in operator FIFO"),
            &uncertainties,
            &[],
        );
        queue.observe(&queued);
        assert_eq!(queue.iter().count(), 3, "queued updates one keyed toast");
        assert_eq!(
            queue.iter().last().unwrap().message,
            "Queued 3 command(s) in operator FIFO"
        );
    }

    #[test]
    fn refusals_are_worded_in_the_queue_locale_with_error_tail_and_acknowledgement() {
        let mut queue = ToastQueue {
            locale: Locale::new(Language::Spanish),
            ..ToastQueue::default()
        };
        let refusal = CommandRefusalNotice {
            command_id: "c1".to_owned(),
            code: "conflict".to_owned(),
            message: "the project is locked against edits".to_owned(),
            reason: Some(RefusalReason::ProjectLocked),
            issue: Some("project_locked".to_owned()),
            error: "Edit refused (project_locked): the project is locked against edits".to_owned(),
            script_run: None,
        };
        let error = format!("{}; Recording to /media/a failed", refusal.error);
        let refusals = [refusal];
        let obs = observation(
            StudioConnectionStatus::Ready,
            Some(&error),
            None,
            &[],
            &refusals,
        );
        queue.observe(&obs);
        let toasts = queue.iter().collect::<Vec<_>>();
        assert_eq!(toasts.len(), 1);
        assert_eq!(toasts[0].kind, ToastKind::Error);
        assert!(toasts[0].message.contains("Comando rechazado:"));
        assert!(
            toasts[0]
                .message
                .ends_with("; Recording to /media/a failed")
        );
        assert!(
            toasts[0]
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("project_locked"))
        );

        let mut acknowledged = ToastQueue::default();
        acknowledged.acknowledge_refusal(Some("c1"));
        acknowledged.observe(&obs);
        assert_eq!(acknowledged.iter().count(), 1);
        assert_eq!(
            acknowledged.iter().next().unwrap().message,
            "Recording to /media/a failed"
        );
    }
}
