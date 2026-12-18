//! System audio input form drafts, validation, and tile presentation
//! (AU-011).
//!
//! The Add-input system audio form picks a backend and a device from the
//! server's listing or a typed name, validating with the server's rule. The
//! tile badge and tooltip derive from the replicated input status and config.
//! The pure draft state, device choice, field problems, and localized
//! presentation live here so any shell can render identical controls.

use fm_protocol::{
    SystemAudioBackend, SystemAudioConfig, SystemAudioDevice, SystemAudioEntry,
    SystemAudioInventory, SystemAudioState, SystemAudioStatus, default_system_audio_device,
};

use crate::i18n::{Arg, Locale, Msg};
use crate::network_stream_workflow::{FieldProblem, StreamBadgeTone};

/// The system audio form of the Add input dialog.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SystemAudioDraft {
    pub backend: SystemAudioBackend,
    pub device: String,
    /// The operator typed the device; a backend change no longer suggests
    /// one.
    pub device_edited: bool,
}

impl Default for SystemAudioDraft {
    fn default() -> Self {
        let backend = SystemAudioBackend::Pulse;
        Self {
            backend,
            device: default_system_audio_device(backend).to_owned(),
            device_edited: false,
        }
    }
}

/// The form field a problem belongs to: the device is the only one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SystemAudioField {
    Device,
}

impl SystemAudioField {
    /// The field's label, as the form shows it.
    #[must_use]
    pub const fn label(self) -> Msg {
        match self {
            Self::Device => Msg::SaDevice,
        }
    }
}

/// What the device picker shows chosen.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceChoice<'a> {
    /// The audio system's default device.
    Default,
    /// A device the server listed.
    Listed(&'a SystemAudioDevice),
    /// A typed name the server did not list.
    Typed,
}

impl SystemAudioDraft {
    /// A draft capturing `config`, for editing an input's device.
    #[must_use]
    pub fn of(config: &SystemAudioConfig) -> Self {
        Self {
            backend: config.backend,
            device: config.device.clone(),
            device_edited: config.device != default_system_audio_device(config.backend),
        }
    }

    /// Switches the audio system, choosing its default device unless the
    /// operator typed or picked another.
    pub fn set_backend(&mut self, backend: SystemAudioBackend) {
        self.backend = backend;
        if !self.device_edited {
            default_system_audio_device(backend).clone_into(&mut self.device);
        }
    }

    /// What the picker shows chosen, given the server's listed devices.
    #[must_use]
    pub fn choice<'a>(&self, inventory: Option<&'a SystemAudioInventory>) -> DeviceChoice<'a> {
        if self.device == default_system_audio_device(self.backend) {
            return DeviceChoice::Default;
        }
        inventory
            .and_then(|inventory| {
                inventory
                    .devices_of(self.backend)
                    .find(|device| device.device == self.device)
            })
            .map_or(DeviceChoice::Typed, DeviceChoice::Listed)
    }

    /// Picks the audio system's default device.
    pub fn choose_default(&mut self) {
        default_system_audio_device(self.backend).clone_into(&mut self.device);
        self.device_edited = false;
    }

    /// Picks a listed device (and its audio system).
    pub fn choose(&mut self, device: &SystemAudioDevice) {
        self.backend = device.backend;
        device.device.clone_into(&mut self.device);
        self.device_edited = true;
    }

    /// The configuration the daemon would accept, or why not (an English
    /// catalog reason).
    ///
    /// # Errors
    ///
    /// Returns the English catalog reason when the form is not valid.
    pub fn config(&self) -> Result<SystemAudioConfig, &'static str> {
        self.checked().map_err(|problem| problem.reason)
    }

    /// The configuration, or the field to fix and why.
    ///
    /// # Errors
    ///
    /// Returns the field and English catalog reason of the first invalid
    /// value.
    pub fn checked(&self) -> Result<SystemAudioConfig, FieldProblem<SystemAudioField>> {
        if self.device.is_empty() {
            return Err(FieldProblem::prompt(
                SystemAudioField::Device,
                Msg::SaReasonDeviceEmpty.en(),
            ));
        }
        let config = SystemAudioConfig::new(self.backend, self.device.clone());
        config.validate().map_err(|_| {
            FieldProblem::error(SystemAudioField::Device, Msg::SaReasonDeviceInvalid.en())
        })?;
        Ok(config)
    }
}

const fn backend_text(backend: SystemAudioBackend) -> Msg {
    match backend {
        SystemAudioBackend::Pulse => Msg::SaBackendPulse,
        SystemAudioBackend::Alsa => Msg::SaBackendAlsa,
    }
}

/// A listed device as the picker names it: its description (or its name),
/// then its channels and whether it is an output monitor or the default.
#[must_use]
pub fn device_label(l: Locale, device: &SystemAudioDevice) -> String {
    let mut parts = vec![if device.description.is_empty() {
        device.device.clone()
    } else {
        device.description.clone()
    }];
    if let Some(channels) = device.channels {
        parts.push(l.format(
            Msg::SaTagChannels,
            &[("count", Arg::from(u64::from(channels)))],
        ));
    }
    if device.monitor {
        parts.push(l.text(Msg::SaTagMonitor).to_owned());
    }
    if device.default {
        parts.push(l.text(Msg::SaTagDefault).to_owned());
    }
    parts.join(" · ")
}

/// The line over the picker: the listing state for `backend`, and whether
/// it reads as a problem (amber).
#[must_use]
pub fn list_line(
    l: Locale,
    backend: SystemAudioBackend,
    inventory: Option<&SystemAudioInventory>,
) -> (String, bool) {
    let Some(inventory) = inventory else {
        return (l.text(Msg::SaListUnknown).to_owned(), false);
    };
    if !inventory.supported {
        return (l.text(Msg::SaListUnsupported).to_owned(), true);
    }
    let name = l.text(backend_text(backend));
    if let Some(error) = inventory.error_of(backend) {
        return (
            l.format(
                Msg::SaListError,
                &[("backend", Arg::Str(name)), ("error", Arg::Str(error))],
            ),
            true,
        );
    }
    let count = inventory.devices_of(backend).count();
    if count == 0 {
        return (
            l.format(Msg::SaListEmpty, &[("backend", Arg::Str(name))]),
            true,
        );
    }
    (
        l.format(
            Msg::SaListCount,
            &[
                ("count", Arg::from(count as u64)),
                ("backend", Arg::Str(name)),
            ],
        ),
        false,
    )
}

/// The tile badge for a system audio status: its text and tone, or `None`
/// while nothing captures the device (idle).
#[must_use]
pub fn system_audio_badge(
    l: Locale,
    status: &SystemAudioStatus,
) -> Option<(String, StreamBadgeTone)> {
    Some(match status.state {
        SystemAudioState::Idle => return None,
        SystemAudioState::Opening => (
            l.text(Msg::SaBadgeOpening).to_owned(),
            StreamBadgeTone::Muted,
        ),
        SystemAudioState::Live => (l.text(Msg::Live).to_owned(), StreamBadgeTone::Live),
        SystemAudioState::Reopening { attempt, .. } => (
            l.format(
                Msg::SaBadgeReopening,
                &[("attempt", Arg::from(u64::from(attempt)))],
            ),
            StreamBadgeTone::Pending,
        ),
        SystemAudioState::Failed => (l.text(Msg::ConnFailed).to_owned(), StreamBadgeTone::Fault),
    })
}

/// The tile tooltip line for a system audio input: the device and its
/// audio system, the state, the reopens, and the last error.
#[must_use]
pub fn system_audio_details(l: Locale, entry: &SystemAudioEntry) -> String {
    let status = &entry.status;
    let state = system_audio_badge(l, status)
        .map_or_else(|| l.text(Msg::NsBadgeIdle).to_owned(), |(text, _)| text);
    let backend = l.text(backend_text(entry.config.backend));
    let mut lines = vec![l.format(
        Msg::SaDetail,
        &[
            ("device", Arg::Str(&entry.config.device)),
            ("backend", Arg::Str(backend)),
            ("state", Arg::Str(&state)),
        ],
    )];
    if status.reopens > 0 {
        lines.push(l.format(
            Msg::SaDetailReopens,
            &[("count", Arg::from(u64::from(status.reopens)))],
        ));
    }
    if let SystemAudioState::Reopening { next_in_ms, .. } = status.state {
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

#[cfg(test)]
mod tests {
    use fm_protocol::SystemAudioBackendError;

    use super::*;
    use crate::i18n::Language;

    fn listed(backend: SystemAudioBackend, device: &str) -> SystemAudioDevice {
        SystemAudioDevice {
            backend,
            device: device.into(),
            description: format!("{device} description"),
            channels: Some(2),
            default: false,
            monitor: false,
        }
    }

    fn inventory() -> SystemAudioInventory {
        let mut monitor = listed(SystemAudioBackend::Pulse, "sink.monitor");
        monitor.monitor = true;
        monitor.default = true;
        SystemAudioInventory {
            supported: true,
            devices: vec![
                monitor,
                listed(SystemAudioBackend::Alsa, "plughw:Loopback,1"),
            ],
            errors: Vec::new(),
        }
    }

    #[test]
    fn the_form_suggests_a_device_and_validates_like_the_daemon() {
        let mut draft = SystemAudioDraft::default();
        assert_eq!(
            draft.config(),
            Ok(SystemAudioConfig::new(
                SystemAudioBackend::Pulse,
                "@DEFAULT_MONITOR@"
            ))
        );
        draft.set_backend(SystemAudioBackend::Alsa);
        assert_eq!(draft.device, "default");
        draft.device = "plughw:1,0".into();
        draft.device_edited = true;
        draft.set_backend(SystemAudioBackend::Pulse);
        assert_eq!(draft.device, "plughw:1,0", "a typed device stays");
        draft.device.clear();
        let problem = draft.checked().unwrap_err();
        assert!(problem.prompt);
        assert_eq!(problem.field.label(), Msg::SaDevice);
        draft.device = "-f lavfi".into();
        let problem = draft.checked().unwrap_err();
        assert!(!problem.prompt);
        assert_eq!(problem.reason, Msg::SaReasonDeviceInvalid.en());
    }

    #[test]
    fn the_picker_follows_the_listed_devices_and_typed_names() {
        let inventory = inventory();
        let mut draft = SystemAudioDraft::default();
        assert_eq!(draft.choice(Some(&inventory)), DeviceChoice::Default);
        assert_eq!(draft.choice(None), DeviceChoice::Default);
        draft.choose(&inventory.devices[0]);
        assert_eq!(draft.device, "sink.monitor");
        assert!(draft.device_edited);
        assert_eq!(
            draft.choice(Some(&inventory)),
            DeviceChoice::Listed(&inventory.devices[0])
        );
        assert_eq!(draft.choice(None), DeviceChoice::Typed, "not listed yet");
        draft.choose(&inventory.devices[1]);
        assert_eq!(draft.backend, SystemAudioBackend::Alsa);
        assert_eq!(
            draft.config(),
            Ok(SystemAudioConfig::new(
                SystemAudioBackend::Alsa,
                "plughw:Loopback,1"
            ))
        );
        draft.device = "hw:CARD=Other,DEV=0".into();
        assert_eq!(draft.choice(Some(&inventory)), DeviceChoice::Typed);
        assert!(draft.config().is_ok());
        draft.choose_default();
        assert_eq!(draft.device, "default");
        assert!(!draft.device_edited);
        draft.set_backend(SystemAudioBackend::Pulse);
        assert_eq!(draft.device, "@DEFAULT_MONITOR@");
        let edited = SystemAudioDraft::of(&SystemAudioConfig::new(
            SystemAudioBackend::Pulse,
            "sink.monitor",
        ));
        assert_eq!(
            edited.choice(Some(&inventory)),
            DeviceChoice::Listed(&inventory.devices[0])
        );
        assert!(edited.device_edited);
    }

    #[test]
    fn the_list_line_and_labels_read_the_server_listing() {
        let l = Locale::new(Language::English);
        let inventory = inventory();
        assert_eq!(
            device_label(l, &inventory.devices[0]),
            "sink.monitor description · 2 channels · output monitor · system default"
        );
        let mut bare = inventory.devices[1].clone();
        bare.description.clear();
        bare.channels = Some(1);
        assert_eq!(device_label(l, &bare), "plughw:Loopback,1 · 1 channel");
        let pulse = SystemAudioBackend::Pulse;
        assert_eq!(
            list_line(l, pulse, None),
            (l.text(Msg::SaListUnknown).to_owned(), false)
        );
        let mut failed = inventory.clone();
        failed.devices.clear();
        failed.errors = vec![SystemAudioBackendError {
            backend: pulse,
            error: "pactl is not installed".into(),
        }];
        assert_eq!(
            list_line(l, pulse, Some(&failed)),
            (
                "PulseAudio / PipeWire could not be listed: pactl is not installed".to_owned(),
                true
            )
        );
        assert!(list_line(l, SystemAudioBackend::Alsa, Some(&failed)).1);
        assert_eq!(
            list_line(l, pulse, Some(&SystemAudioInventory::unsupported())),
            (l.text(Msg::SaListUnsupported).to_owned(), true)
        );
        let es = Locale::new(Language::Spanish);
        assert_ne!(
            device_label(es, &inventory.devices[0]),
            device_label(l, &inventory.devices[0])
        );
    }

    #[test]
    fn badges_and_details_follow_the_status() {
        let l = Locale::new(Language::English);
        assert_eq!(system_audio_badge(l, &SystemAudioStatus::default()), None);
        let reopening = SystemAudioStatus {
            state: SystemAudioState::Reopening {
                attempt: 2,
                next_in_ms: 1_500,
            },
            reopens: 2,
            last_error: Some("No such device".into()),
        };
        assert_eq!(
            system_audio_badge(l, &reopening).unwrap(),
            ("REOPENING 2".to_owned(), StreamBadgeTone::Pending)
        );
        let entry = SystemAudioEntry {
            input: fm_protocol::WireInputId::new(core::num::NonZeroU128::new(3).unwrap()),
            config: SystemAudioConfig::new(SystemAudioBackend::Alsa, "hw:Loopback,1"),
            status: reopening,
        };
        let details = system_audio_details(l, &entry);
        assert!(details.contains("hw:Loopback,1"), "{details}");
        assert!(details.contains("ALSA"), "{details}");
        assert!(details.contains("reopened 2 times"), "{details}");
        assert!(details.contains("Next attempt in 2 s"), "{details}");
        assert!(details.contains("Last error: No such device"), "{details}");
    }
}
