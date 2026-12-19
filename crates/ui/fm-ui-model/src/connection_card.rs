//! The centered connection/status card content (Step 4 row A).
//!
//! The console shows a card over the monitors whenever controls are not
//! Ready. The wording and tone live here so any shell renders the same
//! status; the egui shell only paints the card.

use crate::i18n::{Arg, Locale, Msg, host_message};
use crate::switching::{ReconnectStatus, StudioConnectionStatus};

/// Visual tone of the connection card.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CardTone {
    /// Work in progress (connecting, synchronizing, retrying).
    Busy,
    /// Terminal failure that needs operator attention.
    Error,
    /// Idle without a connection.
    Idle,
}

/// Content of the connection card.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConnectionCard {
    pub title: String,
    pub detail: String,
    pub tone: CardTone,
    /// The last connection error while retrying, when one is known.
    pub last_error: Option<String>,
}

/// Returns the card to show, or `None` when the console is Ready with state.
#[must_use]
pub fn connection_card(
    l: Locale,
    connection_status: StudioConnectionStatus,
    has_view: bool,
    reconnect: Option<ReconnectStatus>,
    error: Option<&str>,
) -> Option<ConnectionCard> {
    // A terminal failure already shows its error as the detail.
    let last_error = match connection_status {
        StudioConnectionStatus::Failed => None,
        _ => error.map(|error| host_message(l, error)),
    };
    let card = |title: Msg, detail: String, tone| {
        Some(ConnectionCard {
            title: l.text(title).to_owned(),
            detail,
            tone,
            last_error: last_error.clone(),
        })
    };
    match connection_status {
        StudioConnectionStatus::Ready if has_view => None,
        StudioConnectionStatus::Ready | StudioConnectionStatus::Synchronizing => card(
            Msg::CardSynchronizing,
            l.text(Msg::CardSynchronizingDetail).to_owned(),
            CardTone::Busy,
        ),
        StudioConnectionStatus::Launching => card(
            Msg::CardStarting,
            l.text(Msg::CardStartingDetail).to_owned(),
            CardTone::Busy,
        ),
        StudioConnectionStatus::Connecting => card(
            Msg::CardConnecting,
            l.text(Msg::CardConnectingDetail).to_owned(),
            CardTone::Busy,
        ),
        StudioConnectionStatus::Backoff => card(
            Msg::CardReconnecting,
            reconnect.map_or_else(
                || l.text(Msg::CardReconnectWaiting).to_owned(),
                |reconnect| {
                    l.format(
                        Msg::CardReconnectAttempt,
                        &[
                            ("attempt", Arg::from(reconnect.attempt)),
                            ("delay", Arg::Str(&l.seconds_tenths(reconnect.delay_ms))),
                        ],
                    )
                },
            ),
            CardTone::Busy,
        ),
        StudioConnectionStatus::Disconnected => card(
            Msg::CardDisconnected,
            l.text(Msg::CardDisconnectedDetail).to_owned(),
            CardTone::Idle,
        ),
        StudioConnectionStatus::Failed => card(
            Msg::StatusIdleFailed,
            error.map_or_else(
                || l.text(Msg::CardFailedDetail).to_owned(),
                |error| host_message(l, error),
            ),
            CardTone::Error,
        ),
        StudioConnectionStatus::ProtocolMismatch => card(
            Msg::CardProtocol,
            l.text(Msg::CardProtocolDetail).to_owned(),
            CardTone::Error,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Language;

    #[test]
    fn ready_without_view_still_reports_synchronizing() {
        let card = connection_card(
            Locale::ENGLISH,
            StudioConnectionStatus::Ready,
            false,
            None,
            None,
        )
        .unwrap();
        assert_eq!(card.title, "Synchronizing");
    }

    #[test]
    fn reconnecting_reports_attempt_and_delay() {
        let waiting = connection_card(
            Locale::ENGLISH,
            StudioConnectionStatus::Backoff,
            false,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            waiting.detail,
            "Waiting before the next connection attempt…"
        );
        let card = connection_card(
            Locale::ENGLISH,
            StudioConnectionStatus::Backoff,
            false,
            Some(ReconnectStatus {
                attempt: 3,
                delay_ms: 2_450,
            }),
            Some("TCP connect refused"),
        )
        .unwrap();
        assert_eq!(card.title, "Reconnecting");
        assert_eq!(card.tone, CardTone::Busy);
        assert_eq!(
            card.detail,
            "Connection lost · attempt 3 · retrying after 2.4 s"
        );
        assert_eq!(card.last_error.as_deref(), Some("TCP connect refused"));
    }

    #[test]
    fn terminal_states_use_error_tone() {
        let card = connection_card(
            Locale::ENGLISH,
            StudioConnectionStatus::ProtocolMismatch,
            false,
            None,
            None,
        )
        .unwrap();
        assert_eq!(card.title, "Protocol mismatch");
        assert_eq!(card.tone, CardTone::Error);
        let failed = connection_card(
            Locale::ENGLISH,
            StudioConnectionStatus::Failed,
            false,
            None,
            Some("daemon exited"),
        )
        .unwrap();
        assert_eq!(failed.detail, "daemon exited");
        // The failure detail already is the error; it is not repeated.
        assert_eq!(failed.last_error, None);
        let idle = connection_card(
            Locale::ENGLISH,
            StudioConnectionStatus::Disconnected,
            false,
            None,
            None,
        )
        .unwrap();
        assert_eq!(idle.tone, CardTone::Idle);
    }

    #[test]
    fn the_card_is_worded_in_the_console_language() {
        let spanish = Locale::new(Language::Spanish);
        let card = connection_card(
            spanish,
            StudioConnectionStatus::Backoff,
            false,
            Some(ReconnectStatus {
                attempt: 2,
                delay_ms: 1_500,
            }),
            None,
        )
        .unwrap();
        assert_eq!(card.title, "Reconectando");
        assert_eq!(
            card.detail,
            "Conexión perdida · intento 2 · reintento en 1,5 s"
        );
    }
}
