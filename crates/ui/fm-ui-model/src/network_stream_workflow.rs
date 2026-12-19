//! Network stream input form validation and tile presentation helpers
//! (IN-015, IN-016, IN-017).
//!
//! The Add-input stream form validates as the operator types with the same
//! rules the daemon applies. The tile badge and tooltip derive from the
//! replicated stream status and config. The pure form state, field problems,
//! URL password masking, and localized badge/detail text live here so any
//! shell can render identical controls and diagnostics.

use fm_protocol::{
    GiveUp, NetworkStreamConfig, NetworkStreamEntry, NetworkStreamError, NetworkStreamSettings,
    NetworkStreamState, NetworkStreamStatus, StreamMode, StreamProtocol, validate_stream_url,
};

use crate::i18n::{Arg, Locale, Msg};

/// Which collapsed "Advanced" groups of the stream form are open.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StreamAdvanced {
    /// Source: the audio channels.
    pub source: bool,
    /// Connection: the jitter buffer, SRT stream ID, and key length.
    pub connection: bool,
    /// Recovery: the retry waits and the timeout.
    pub recovery: bool,
}

/// Which secret fields show what was typed; every one is masked until its
/// eye key is pressed.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StreamReveal {
    /// The password in the URL's `user:password@` part.
    pub url: bool,
    pub stream_key: bool,
    pub passphrase: bool,
}

/// The stream form of the Add input dialog. `Debug` masks the typed stream
/// key and passphrase.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct NetworkStreamDraft {
    pub url: String,
    pub settings: NetworkStreamSettings,
    /// Reconnect attempts before the input fails; zero never gives up.
    pub give_up_after: u32,
    /// RTMP stream key; empty for none.
    pub stream_key: String,
    /// SRT passphrase; empty for no encryption.
    pub passphrase: String,
    /// SRT stream ID; empty for none.
    pub stream_id: String,
    pub advanced: StreamAdvanced,
    pub reveal: StreamReveal,
}

impl core::fmt::Debug for NetworkStreamDraft {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mask = |secret: &str| if secret.is_empty() { "" } else { "***" };
        formatter
            .debug_struct("NetworkStreamDraft")
            .field("url", &self.url)
            .field("settings", &self.settings)
            .field("give_up_after", &self.give_up_after)
            .field("stream_key", &mask(&self.stream_key))
            .field("passphrase", &mask(&self.passphrase))
            .field("stream_id", &self.stream_id)
            .field("advanced", &self.advanced)
            .field("reveal", &self.reveal)
            .finish()
    }
}

/// The stream form field a validation problem belongs to, so the problem
/// shows under that field.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamField {
    Url,
    Transport,
    Mode,
    StreamKey,
    Passphrase,
    StreamId,
    Latency,
    Jitter,
    /// The first and longest retry waits, which are checked together.
    Backoff,
    GiveUp,
    Timeout,
}

impl StreamField {
    /// The field's label, as the form shows it.
    #[must_use]
    pub const fn label(self) -> Msg {
        match self {
            Self::Url => Msg::NsUrl,
            Self::Transport => Msg::NsTransport,
            Self::Mode => Msg::NsMode,
            Self::StreamKey => Msg::NsStreamKey,
            Self::Passphrase => Msg::NsPassphrase,
            Self::StreamId => Msg::NsStreamId,
            Self::Latency => Msg::NsLatency,
            Self::Jitter => Msg::NsJitter,
            Self::Backoff => Msg::NsBackoffMax,
            Self::GiveUp => Msg::NsGiveUp,
            Self::Timeout => Msg::NsTimeout,
        }
    }
}

/// Why the daemon would refuse a form, and the field to fix.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FieldProblem<F> {
    pub field: F,
    /// An English catalog reason.
    pub reason: &'static str,
    /// The field is merely not filled in yet (no URL typed, no device
    /// chosen): a prompt, not an error, so it is not marked in red.
    pub prompt: bool,
}

impl<F> FieldProblem<F> {
    /// A prompt to fill in a field.
    #[must_use]
    pub const fn prompt(field: F, reason: &'static str) -> Self {
        Self {
            field,
            reason,
            prompt: true,
        }
    }

    /// An error with a catalog reason.
    #[must_use]
    pub const fn error(field: F, reason: &'static str) -> Self {
        Self {
            field,
            reason,
            prompt: false,
        }
    }
}

impl NetworkStreamDraft {
    /// The configuration the form describes, or why the daemon would refuse
    /// it (an English catalog reason). Only the fields of the URL's
    /// protocol are kept: a stream key typed for an `rtmp://` URL is not
    /// sent once the URL becomes `srt://`.
    ///
    /// # Errors
    ///
    /// Returns the English catalog reason when the form is not valid yet.
    pub fn config(&self) -> Result<NetworkStreamConfig, &'static str> {
        self.checked().map_err(|problem| problem.reason)
    }

    /// [`Self::config`], with the field each problem belongs to.
    ///
    /// # Errors
    ///
    /// Returns the field and reason of the first invalid value.
    pub fn checked(&self) -> Result<NetworkStreamConfig, FieldProblem<StreamField>> {
        let url = self.url.trim();
        if url.is_empty() {
            return Err(FieldProblem::prompt(
                StreamField::Url,
                Msg::NsReasonUrlEmpty.en(),
            ));
        }
        let protocol = self.protocol();
        let mut settings = self.settings;
        settings.reconnect.give_up =
            core::num::NonZeroU32::new(self.give_up_after).map_or(GiveUp::Never, GiveUp::After);
        let field = |wanted: StreamProtocol, value: &str| {
            (protocol == Some(wanted) && !value.is_empty()).then(|| value.to_owned())
        };
        let config = NetworkStreamConfig {
            url: url.to_owned(),
            settings,
            stream_id: field(StreamProtocol::Srt, &self.stream_id),
            stream_key: field(StreamProtocol::Rtmp, &self.stream_key),
            passphrase: field(StreamProtocol::Srt, &self.passphrase),
        };
        config.validate().map_err(|error| {
            let (field, reason) = match error {
                NetworkStreamError::InvalidUrl => (StreamField::Url, Msg::NsReasonUrlInvalid),
                NetworkStreamError::UnsupportedScheme => {
                    (StreamField::Url, Msg::RsnUnsupportedScheme)
                }
                NetworkStreamError::ListenPort => (StreamField::Url, Msg::NsReasonListenPort),
                NetworkStreamError::TransportNotRtsp => {
                    (StreamField::Transport, Msg::NsReasonTransport)
                }
                NetworkStreamError::Backoff => (StreamField::Backoff, Msg::NsReasonBackoff),
                NetworkStreamError::JitterBuffer => (StreamField::Jitter, Msg::NsReasonSettings),
                NetworkStreamError::GiveUp => (StreamField::GiveUp, Msg::NsReasonSettings),
                NetworkStreamError::Timeout => (StreamField::Timeout, Msg::NsReasonSettings),
                NetworkStreamError::Latency => (StreamField::Latency, Msg::NsReasonSettings),
                NetworkStreamError::ModeUnsupported => (StreamField::Mode, Msg::NsReasonMode),
                NetworkStreamError::StreamKey => (StreamField::StreamKey, Msg::NsReasonStreamKey),
                NetworkStreamError::Passphrase => {
                    (StreamField::Passphrase, Msg::NsReasonPassphrase)
                }
                NetworkStreamError::StreamId => (StreamField::StreamId, Msg::NsReasonStreamId),
            };
            FieldProblem::error(field, reason.en())
        })?;
        Ok(config)
    }

    /// The protocol the URL names, if it is a valid stream URL.
    #[must_use]
    pub fn protocol(&self) -> Option<StreamProtocol> {
        validate_stream_url(self.url.trim()).ok()
    }
}

/// The byte range of the password in a URL's `user:password@` part, if it
/// has a non-empty one.
#[must_use]
pub fn url_password(url: &str) -> Option<core::ops::Range<usize>> {
    let start = url.find("://")? + 3;
    let rest = &url[start..];
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let at = authority.rfind('@')?;
    let colon = authority[..at].find(':')?;
    (colon + 1 < at).then(|| start + colon + 1..start + at)
}

/// `url` with the password of its `user:password@` part masked character
/// by character, so the text keeps its length and the cursor its place.
#[must_use]
pub fn mask_url_password(url: &str) -> String {
    let Some(range) = url_password(url) else {
        return url.to_owned();
    };
    url.char_indices()
        .map(|(index, c)| if range.contains(&index) { '•' } else { c })
        .collect()
}

/// The tone of a network stream's tile badge.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamBadgeTone {
    /// Connecting or listening, not yet live.
    Muted,
    /// Receiving live pictures.
    Live,
    /// Buffering, stalled, or reconnecting.
    Pending,
    /// The stream failed.
    Fault,
}

/// The tile badge for a stream status: its text and tone, or `None` while
/// nothing receives the stream (idle).
#[must_use]
pub fn stream_badge(l: Locale, status: &NetworkStreamStatus) -> Option<(String, StreamBadgeTone)> {
    Some(match status.state {
        NetworkStreamState::Idle => return None,
        NetworkStreamState::Connecting => (
            l.text(Msg::ConnConnecting).to_owned(),
            StreamBadgeTone::Muted,
        ),
        NetworkStreamState::Listening => (
            l.text(Msg::NsBadgeListening).to_owned(),
            StreamBadgeTone::Muted,
        ),
        NetworkStreamState::Buffering => (
            l.text(Msg::NsBadgeBuffering).to_owned(),
            StreamBadgeTone::Pending,
        ),
        NetworkStreamState::Live => (l.text(Msg::Live).to_owned(), StreamBadgeTone::Live),
        NetworkStreamState::Stalled => (
            l.text(Msg::NsBadgeStalled).to_owned(),
            StreamBadgeTone::Pending,
        ),
        NetworkStreamState::Reconnecting { attempt, .. } => (
            l.format(
                Msg::NsBadgeReconnecting,
                &[("attempt", Arg::from(u64::from(attempt)))],
            ),
            StreamBadgeTone::Pending,
        ),
        NetworkStreamState::Failed => (l.text(Msg::ConnFailed).to_owned(), StreamBadgeTone::Fault),
    })
}

/// The tile tooltip line for a network stream input: the tile help stays
/// within its four lines, so the details share one.
#[must_use]
pub fn stream_details(l: Locale, entry: &NetworkStreamEntry) -> String {
    let status = &entry.status;
    let state = stream_badge(l, status)
        .map_or_else(|| l.text(Msg::NsBadgeIdle).to_owned(), |(text, _)| text);
    let mut lines = vec![
        l.format(
            Msg::NsDetailStream,
            &[
                ("url", Arg::Str(&entry.config.url)),
                ("state", Arg::Str(&state)),
            ],
        ),
        l.format(
            Msg::NsDetailRates,
            &[
                ("kbps", Arg::from(status.bitrate_bps / 1_000)),
                ("buffer", Arg::from(u64::from(status.buffer_ms))),
            ],
        ),
        l.format(
            Msg::NsDetailCounters,
            &[
                ("dropped", Arg::from(status.dropped_frames)),
                ("late", Arg::from(status.late_frames)),
                ("reconnects", Arg::from(u64::from(status.reconnects))),
            ],
        ),
    ];
    if let Some(connection) = connection_details(l, &entry.config) {
        lines.insert(1, connection);
    }
    if status.source_channels > 0 {
        let hearing = match entry.config.settings.audio.first_channel() {
            None => l.text(Msg::NsAudioMix).to_owned(),
            Some(_) => entry.config.settings.audio.token().to_owned(),
        };
        lines.push(l.format(
            Msg::NsDetailAudio,
            &[
                ("count", Arg::from(u64::from(status.source_channels))),
                ("pair", Arg::Str(&hearing)),
            ],
        ));
    }
    if let NetworkStreamState::Reconnecting { next_in_ms, .. } = status.state {
        lines.push(l.format(
            Msg::NsDetailNextAttempt,
            &[("seconds", Arg::from(u64::from(next_in_ms.div_ceil(1_000))))],
        ));
    }
    if let Some(error) = &status.last_error {
        lines.push(l.format(Msg::CardLastError, &[("error", Arg::Str(error))]));
    }
    lines.join(" · ")
}

/// The RTMP or SRT connection line of the tile tooltip: the mode, and for
/// SRT the latency and encryption; `None` for other protocols.
#[must_use]
pub fn connection_details(l: Locale, config: &NetworkStreamConfig) -> Option<String> {
    let protocol = validate_stream_url(&config.url).ok()?;
    let settings = &config.settings;
    let mode = l.text(match settings.mode {
        StreamMode::Caller => Msg::NsModeCaller,
        StreamMode::Listener => Msg::NsModeListener,
        StreamMode::Rendezvous => Msg::NsModeRendezvous,
    });
    match protocol {
        StreamProtocol::Rtmp => Some(l.format(
            Msg::NsDetailRtmp,
            &[
                ("mode", Arg::Str(mode)),
                (
                    "key",
                    Arg::Str(l.text(if config.stream_key.is_some() {
                        Msg::NsDetailKeySet
                    } else {
                        Msg::NsDetailKeyNone
                    })),
                ),
            ],
        )),
        StreamProtocol::Omt => Some(l.text(Msg::NsDetailOmt).to_owned()),
        StreamProtocol::Srt => {
            let encryption = if config.passphrase.is_some() {
                format!("AES-{}", u32::from(settings.key_length.bytes()) * 8)
            } else {
                l.text(Msg::NsDetailUnencrypted).to_owned()
            };
            Some(l.format(
                Msg::NsDetailSrt,
                &[
                    ("mode", Arg::Str(mode)),
                    ("latency", Arg::from(u64::from(settings.latency_ms))),
                    ("encryption", Arg::Str(&encryption)),
                ],
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;
    use fm_protocol::{AudioChannels, NetworkStreamEntry, SrtKeyLength, WireInputId};
    use fm_types::network_stream::REDACTED;

    use super::*;
    use crate::i18n::Language;

    #[test]
    fn the_draft_debug_masks_the_typed_secrets() {
        let draft = NetworkStreamDraft {
            url: "srt://enc.test:9000".into(),
            stream_key: "sk_typed_key".into(),
            passphrase: "typed-passphrase-1".into(),
            ..NetworkStreamDraft::default()
        };
        let debug = format!("{draft:?}");
        assert!(!debug.contains("sk_typed_key"), "{debug}");
        assert!(!debug.contains("typed-passphrase-1"), "{debug}");
        assert!(debug.contains("passphrase: \"***\""), "{debug}");
    }

    #[test]
    fn the_form_validates_like_the_daemon() {
        let mut draft = NetworkStreamDraft::default();
        assert_eq!(draft.config(), Err(Msg::NsReasonUrlEmpty.en()));
        for url in ["ftp://host/live", "file:///etc/passwd"] {
            draft.url = url.into();
            assert_eq!(draft.config(), Err(Msg::RsnUnsupportedScheme.en()), "{url}");
        }
        draft.url = "rtsp://".into();
        assert_eq!(draft.config(), Err(Msg::NsReasonUrlInvalid.en()));
        draft.url = " rtsp://cam.local/live ".into();
        draft.settings.transport = fm_protocol::RtspTransport::Tcp;
        draft.give_up_after = 5;
        let config = draft.config().unwrap();
        assert_eq!(config.url, "rtsp://cam.local/live");
        assert_eq!(
            config.settings.reconnect.give_up,
            GiveUp::After(core::num::NonZeroU32::new(5).unwrap())
        );
        draft.url = "udp://@:9000".into();
        assert_eq!(draft.config(), Err(Msg::NsReasonTransport.en()));
        draft.settings.transport = fm_protocol::RtspTransport::Auto;
        draft.settings.reconnect.backoff_min_ms = 20_000;
        draft.settings.reconnect.backoff_max_ms = 1_000;
        assert_eq!(draft.config(), Err(Msg::NsReasonBackoff.en()));
    }

    #[test]
    fn badges_name_each_receiving_state_in_both_languages() {
        let spanish = Locale::new(Language::Spanish);
        let status = |state| NetworkStreamStatus {
            state,
            ..NetworkStreamStatus::default()
        };
        assert_eq!(
            stream_badge(Locale::ENGLISH, &status(NetworkStreamState::Idle)),
            None
        );
        assert_eq!(
            stream_badge(Locale::ENGLISH, &status(NetworkStreamState::Live))
                .unwrap()
                .0,
            "LIVE"
        );
        let reconnecting = status(NetworkStreamState::Reconnecting {
            attempt: 3,
            next_in_ms: 1_200,
        });
        assert_eq!(
            stream_badge(Locale::ENGLISH, &reconnecting).unwrap().0,
            "RECONNECTING 3"
        );
        assert_eq!(
            stream_badge(spanish, &reconnecting).unwrap().0,
            "RECONECTANDO 3"
        );
        let details = stream_details(
            Locale::ENGLISH,
            &NetworkStreamEntry {
                input: WireInputId::new(NonZeroU128::new(2).unwrap()),
                config: NetworkStreamConfig::new("rtsp://***@cam.local/live"),
                status: NetworkStreamStatus {
                    last_error: Some("Connection refused".into()),
                    ..reconnecting
                },
            },
        );
        assert!(details.contains("rtsp://***@cam.local/live"), "{details}");
        assert!(details.contains("Next attempt in 2 s"), "{details}");
        assert!(
            details.contains("Last error: Connection refused"),
            "{details}"
        );
        assert!(!details.contains('\n'), "{details}");
    }

    #[test]
    fn the_form_keeps_only_the_fields_of_its_protocol() {
        let mut draft = NetworkStreamDraft {
            url: "rtmp://0.0.0.0:1935/live".into(),
            stream_key: "sk_live".into(),
            passphrase: "0123456789".into(),
            stream_id: "cam".into(),
            ..NetworkStreamDraft::default()
        };
        draft.settings.mode = StreamMode::Listener;
        let config = draft.config().unwrap();
        assert_eq!(config.stream_key.as_deref(), Some("sk_live"));
        assert_eq!(config.passphrase, None);
        assert_eq!(config.stream_id, None);
        draft.url = "rtmp://0.0.0.0:80/live".into();
        assert_eq!(draft.config(), Err(Msg::NsReasonListenPort.en()));
        draft.url = "srt://0.0.0.0:9000".into();
        let config = draft.config().unwrap();
        assert_eq!(config.stream_key, None);
        assert_eq!(config.passphrase.as_deref(), Some("0123456789"));
        assert_eq!(config.stream_id.as_deref(), Some("cam"));
        draft.passphrase = "short".into();
        assert_eq!(draft.config(), Err(Msg::NsReasonPassphrase.en()));
        draft.passphrase.clear();
        draft.settings.mode = StreamMode::Rendezvous;
        draft.url = "rtmp://h/live".into();
        assert_eq!(draft.config(), Err(Msg::NsReasonMode.en()));
    }

    #[test]
    fn srt_details_name_mode_latency_encryption_and_source_audio() {
        let spanish = Locale::new(Language::Spanish);
        let mut config = NetworkStreamConfig::new("srt://enc.test:9000");
        config.settings.mode = StreamMode::Listener;
        config.settings.latency_ms = 200;
        config.settings.key_length = SrtKeyLength::Aes256;
        config.settings.audio = AudioChannels::Pair34;
        config.passphrase = Some(REDACTED.into());
        let entry = NetworkStreamEntry {
            input: WireInputId::new(NonZeroU128::new(2).unwrap()),
            config,
            status: NetworkStreamStatus {
                state: NetworkStreamState::Live,
                bitrate_bps: 4_000_000,
                source_channels: 8,
                ..NetworkStreamStatus::default()
            },
        };
        let details = stream_details(Locale::ENGLISH, &entry);
        assert!(
            details.contains("SRT LISTENER, 200 ms latency, AES-256"),
            "{details}"
        );
        assert!(details.contains("4,000 kb/s"), "{details}");
        assert!(
            details.contains("Source audio: 8 channels, hearing 3-4"),
            "{details}"
        );
        let details = stream_details(spanish, &entry);
        assert!(details.contains("SRT ESCUCHA"), "{details}");
        let mut rtmp = NetworkStreamConfig::new("rtmp://0.0.0.0:1935/live");
        rtmp.stream_key = Some(REDACTED.into());
        assert_eq!(
            connection_details(Locale::ENGLISH, &rtmp).unwrap(),
            "RTMP CALLER, stream key set"
        );
    }

    #[test]
    fn problems_name_the_field_they_belong_to() {
        let mut draft = NetworkStreamDraft::default();
        let problem = draft.checked().unwrap_err();
        assert_eq!(problem.field, StreamField::Url);
        assert!(problem.prompt, "an empty URL is still to be typed");
        draft.url = "rtsp://".into();
        assert_eq!(
            draft.checked().unwrap_err(),
            FieldProblem::error(StreamField::Url, Msg::NsReasonUrlInvalid.en())
        );
        draft.url = "rtsp://cam.local/live".into();
        draft.settings.reconnect.backoff_min_ms = 500;
        draft.settings.reconnect.backoff_max_ms = 400;
        assert_eq!(
            draft.checked().unwrap_err(),
            FieldProblem::error(StreamField::Backoff, Msg::NsReasonBackoff.en())
        );
        assert_eq!(StreamField::Backoff.label(), Msg::NsBackoffMax);
    }

    #[test]
    fn only_the_url_password_is_masked() {
        let url = "rtsp://operator:s3cret@10.0.0.42:554/stream1";
        assert_eq!(
            mask_url_password(url),
            "rtsp://operator:••••••@10.0.0.42:554/stream1"
        );
        assert_eq!(mask_url_password(url).chars().count(), url.chars().count());
        for plain in [
            "rtsp://cam.local/live",
            "rtsp://operator@cam.local/live",
            "rtsp://operator:@cam.local/live",
            "http://cam.local/a:b@c",
            "not a url",
        ] {
            assert_eq!(url_password(plain), None, "{plain}");
            assert_eq!(mask_url_password(plain), plain);
        }
        assert_eq!(
            url_password("rtsp://u:p@ss@h/live").map(|range| &"rtsp://u:p@ss@h/live"[range]),
            Some("p@ss")
        );
    }
}
