//! Capturing camera/capture-card form drafts, validation, and tile
//! presentation (IN-001).
//!
//! The Add-input capture form picks a device from the server's inventory,
//! filters and chooses one of its formats (or Automatic), configures audio
//! and the loss slate, and validates with the daemon's rules. The tile badge
//! and tooltip summarize the latest `capture_status`. The pure draft state,
//! field problems, inventory wording, and localized presentation live here.

use std::collections::BTreeSet;

use fm_protocol::{
    CaptureAudio, CaptureDevice, CaptureError, CaptureFormat, CaptureInputConfig,
    CaptureInputEntry, CaptureInventory, CaptureLossReason, CaptureLossSlate, CapturePixelFormat,
    CaptureScan, CaptureSettings, CaptureSignalState, CaptureStatus, validate_stable_key,
};
use fm_types::MAX_INPUT_NAME_BYTES;
use fm_types::capture::{MAX_ALSA_DEVICE_BYTES, ResolutionClass};

use crate::i18n::{Arg, Locale, Msg};
use crate::network_stream_workflow::{FieldProblem, StreamBadgeTone};

/// The audio a new capture input hears, as the form offers it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AudioChoice {
    None,
    #[default]
    Paired,
    /// The ALSA device typed in [`CaptureDraft::alsa_device`].
    Alsa,
}

/// The format list's filters; `None` shows every value.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FormatFilter {
    pub size: Option<(u32, u32)>,
    /// Frames per second, in millihertz.
    pub rate: Option<u64>,
    pub pixel: Option<CapturePixelFormat>,
}

impl FormatFilter {
    /// Whether `format` passes every active filter.
    #[must_use]
    pub fn admits(self, format: &CaptureFormat) -> bool {
        self.size
            .is_none_or(|size| size == (format.width, format.height))
            && self.rate.is_none_or(|rate| rate == format.millihertz())
            && self.pixel.is_none_or(|pixel| pixel == format.pixel_format)
    }
}

/// The capture form of the Add input dialog.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CaptureDraft {
    /// The chosen device's stable key.
    pub device: Option<String>,
    /// The requested format; `None` is Automatic.
    pub format: Option<CaptureFormat>,
    pub audio: AudioChoice,
    pub alsa_device: String,
    pub loss: CaptureLossSlate,
    pub filter: FormatFilter,
    /// The format filters show (the Format section's Advanced group).
    pub advanced: bool,
}

/// The capture form field a validation problem belongs to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaptureField {
    Device,
    Format,
    Alsa,
}

impl CaptureField {
    /// The field's label, as the form shows it.
    #[must_use]
    pub const fn label(self) -> Msg {
        match self {
            Self::Device => Msg::CapDevice,
            Self::Format => Msg::CapFormat,
            Self::Alsa => Msg::CapAlsaDevice,
        }
    }
}

impl CaptureDraft {
    /// The configuration the form describes, or why the daemon would refuse
    /// it (an English catalog reason).
    ///
    /// # Errors
    ///
    /// Returns the English catalog reason when the form is not valid.
    pub fn config(&self) -> Result<CaptureInputConfig, &'static str> {
        self.checked().map_err(|problem| problem.reason)
    }

    /// [`Self::config`], with the field each problem belongs to.
    ///
    /// # Errors
    ///
    /// Returns the field and English catalog reason of the first invalid
    /// value.
    pub fn checked(&self) -> Result<CaptureInputConfig, FieldProblem<CaptureField>> {
        let stable_key = self
            .device
            .as_deref()
            .filter(|key| validate_stable_key(key).is_ok())
            .ok_or(FieldProblem::prompt(
                CaptureField::Device,
                Msg::CapReasonNoDevice.en(),
            ))?;
        let audio = match self.audio {
            AudioChoice::None => CaptureAudio::None,
            AudioChoice::Paired => CaptureAudio::Paired,
            AudioChoice::Alsa => CaptureAudio::Alsa(self.alsa_device.trim().to_owned()),
        };
        let config = CaptureInputConfig {
            stable_key: stable_key.to_owned(),
            settings: CaptureSettings {
                format: self.format,
                audio,
                loss: self.loss,
            },
        };
        config.validate().map_err(|error| match error {
            // An empty name is still to be typed, not wrong.
            CaptureError::AlsaDevice if self.alsa_device.trim().is_empty() => {
                FieldProblem::prompt(CaptureField::Alsa, Msg::CapReasonAlsa.en())
            }
            CaptureError::AlsaDevice => {
                FieldProblem::error(CaptureField::Alsa, Msg::CapReasonAlsa.en())
            }
            CaptureError::StableKey => {
                FieldProblem::prompt(CaptureField::Device, Msg::CapReasonNoDevice.en())
            }
            CaptureError::Dimensions
            | CaptureError::Rate
            | CaptureError::FormatToken
            | CaptureError::Token => {
                FieldProblem::error(CaptureField::Format, Msg::CapReasonSettings.en())
            }
        })?;
        Ok(config)
    }

    /// Chooses `device`: a requested format it does not offer reverts to
    /// Automatic, and the filters reset.
    pub fn select_device(&mut self, device: &CaptureDevice) {
        if self.device.as_deref() != Some(device.stable_key.as_str()) {
            self.filter = FormatFilter::default();
        }
        self.device = Some(device.stable_key.clone());
        if self
            .format
            .is_some_and(|format| !device.formats.contains(&format))
        {
            self.format = None;
        }
    }
}

/// What the operator did in the capture form this frame.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CaptureFormOutcome {
    /// Rescan was pressed: ask the daemon for its devices again.
    pub rescan: bool,
    /// A device was chosen: its name, to suggest as the input name.
    pub picked: Option<String>,
}

/// A unique input name for a device: its name, else its name numbered.
#[must_use]
pub fn suggested_name(device: &str, taken: &[&str]) -> Option<String> {
    let mut base = device.trim().to_owned();
    // Room for a ` NN` suffix within the name limit.
    let limit = MAX_INPUT_NAME_BYTES - 4;
    if base.len() > limit {
        let mut end = limit;
        while !base.is_char_boundary(end) {
            end -= 1;
        }
        base.truncate(end);
        let trimmed = base.trim_end().len();
        base.truncate(trimmed);
    }
    if base.is_empty() {
        return None;
    }
    if !taken.contains(&base.as_str()) {
        return Some(base);
    }
    (2..=taken.len() + 2)
        .map(|number| format!("{base} {number}"))
        .find(|name| !taken.contains(&name.as_str()))
}

/// The inventory status line: unknown, no backend, a failed scan, none
/// found, or how many were found.
#[must_use]
pub fn inventory_line(l: Locale, inventory: Option<&CaptureInventory>) -> (String, bool) {
    let Some(inventory) = inventory else {
        return (l.text(Msg::CapInventoryUnknown).to_owned(), false);
    };
    let Some(backend) = inventory.backend.as_deref() else {
        return (l.text(Msg::CapInventoryNoBackend).to_owned(), true);
    };
    let mut line = if inventory.devices.is_empty() {
        l.format(Msg::CapInventoryEmpty, &[("backend", Arg::Str(backend))])
    } else {
        l.format(
            Msg::CapInventoryCount,
            &[
                ("count", Arg::from(inventory.devices.len() as u64)),
                ("backend", Arg::Str(backend)),
            ],
        )
    };
    if let Some(error) = &inventory.error {
        line.push_str(". ");
        line.push_str(&l.format(Msg::CapInventoryError, &[("error", Arg::Str(error))]));
        return (line, true);
    }
    (line, inventory.devices.is_empty())
}

/// A frame rate in frames per second: `30`, `29.97`.
#[must_use]
pub fn rate_text(millihertz: u64) -> String {
    if millihertz.is_multiple_of(1_000) {
        (millihertz / 1_000).to_string()
    } else {
        let hundredths = (millihertz + 5) / 10;
        format!("{}.{:02}", hundredths / 100, hundredths % 100)
    }
}

const fn scan_text(scan: CaptureScan) -> Msg {
    match scan {
        CaptureScan::Progressive => Msg::CapScanProgressive,
        CaptureScan::InterlacedTff => Msg::CapScanTff,
        CaptureScan::InterlacedBff => Msg::CapScanBff,
    }
}

/// The help of one format in the picker.
#[must_use]
pub fn format_hover(l: Locale, format: &CaptureFormat) -> String {
    l.format(
        Msg::CapFormatOptionHover,
        &[
            ("format", Arg::Str(&format.label())),
            ("class", Arg::Str(format.class().label())),
            ("scan", Arg::Str(l.text(scan_text(format.scan)))),
        ],
    )
}

const fn loss_reason(reason: CaptureLossReason) -> Msg {
    match reason {
        CaptureLossReason::Unplugged => Msg::CapLostUnplugged,
        CaptureLossReason::Stalled => Msg::CapLostStalled,
        CaptureLossReason::NoSignal => Msg::CapLostNoSignal,
        CaptureLossReason::Error => Msg::CapLostError,
    }
}

/// The tile badge for a capture status: its text and tone, or `None`
/// while nothing acquires the device (idle).
#[must_use]
pub fn capture_badge(l: Locale, status: &CaptureStatus) -> Option<(String, StreamBadgeTone)> {
    Some(match status.state {
        CaptureSignalState::Idle => return None,
        CaptureSignalState::Starting => (
            l.text(Msg::StreamStarting).to_owned(),
            StreamBadgeTone::Pending,
        ),
        CaptureSignalState::Live => (l.text(Msg::Live).to_owned(), StreamBadgeTone::Live),
        CaptureSignalState::SignalLost => (
            l.text(Msg::CapBadgeSignalLost).to_owned(),
            StreamBadgeTone::Fault,
        ),
        CaptureSignalState::Failed => (l.text(Msg::ConnFailed).to_owned(), StreamBadgeTone::Fault),
    })
}

/// The tile tooltip line for a capture input: the tile help stays within
/// its four lines, so the details share one.
#[must_use]
pub fn capture_details(l: Locale, entry: &CaptureInputEntry) -> String {
    let status = &entry.status;
    let mut state = capture_badge(l, status)
        .map_or_else(|| l.text(Msg::NsBadgeIdle).to_owned(), |(text, _)| text);
    if status.state == CaptureSignalState::SignalLost
        && let Some(reason) = status.reason
    {
        state = l.format(
            Msg::CapDetailLost,
            &[
                ("state", Arg::Str(&state)),
                ("reason", Arg::Str(l.text(loss_reason(reason)))),
            ],
        );
    }
    let device = status
        .device
        .as_deref()
        .unwrap_or(entry.config.stable_key.as_str());
    let format = status.format.map_or_else(
        || l.text(Msg::CapDetailNoFormat).to_owned(),
        |format| format.label(),
    );
    let mut lines = vec![
        l.format(
            Msg::CapDetailDevice,
            &[("device", Arg::Str(device)), ("state", Arg::Str(&state))],
        ),
        l.format(
            Msg::CapDetailFormat,
            &[
                ("format", Arg::Str(&format)),
                (
                    "audio",
                    Arg::Str(l.text(if status.audio {
                        Msg::CapDetailAudioOn
                    } else {
                        Msg::CapDetailAudioOff
                    })),
                ),
            ],
        ),
        l.format(
            Msg::CapDetailCounters,
            &[
                ("losses", Arg::from(u64::from(status.losses))),
                ("recoveries", Arg::from(u64::from(status.recoveries))),
                (
                    "renegotiations",
                    Arg::from(u64::from(status.renegotiations)),
                ),
            ],
        ),
    ];
    if let Some(error) = &status.last_error {
        lines.push(l.format(Msg::CardLastError, &[("error", Arg::Str(error))]));
    }
    lines.join(" · ")
}

/// The distinct picture sizes offered by `device`'s formats, largest first.
#[must_use]
pub fn filter_sizes(device: &CaptureDevice) -> Vec<(u32, u32)> {
    let sizes: BTreeSet<(u32, u32)> = device
        .formats
        .iter()
        .map(|format| (format.width, format.height))
        .collect();
    let mut sizes: Vec<_> = sizes.into_iter().collect();
    sizes.sort_by_key(|&(width, height)| std::cmp::Reverse(u64::from(width) * u64::from(height)));
    sizes
}

/// The distinct frame rates offered by `device`'s formats, fastest first.
#[must_use]
pub fn filter_rates(device: &CaptureDevice) -> Vec<u64> {
    let rates: BTreeSet<u64> = device
        .formats
        .iter()
        .map(CaptureFormat::millihertz)
        .collect();
    rates.into_iter().rev().collect()
}

/// The distinct pixel formats offered by `device`'s formats.
#[must_use]
pub fn filter_pixels(device: &CaptureDevice) -> Vec<CapturePixelFormat> {
    let pixels: BTreeSet<CapturePixelFormat> = device
        .formats
        .iter()
        .map(|format| format.pixel_format)
        .collect();
    pixels.into_iter().collect()
}

/// The device's formats passing `filter`, largest and fastest first.
#[must_use]
pub fn filtered_formats(device: &CaptureDevice, filter: FormatFilter) -> Vec<CaptureFormat> {
    let mut formats: Vec<CaptureFormat> = device
        .formats
        .iter()
        .copied()
        .filter(|format| filter.admits(format))
        .collect();
    formats.sort_by_key(|format| {
        (
            std::cmp::Reverse(u64::from(format.width) * u64::from(format.height)),
            std::cmp::Reverse(format.millihertz()),
            format.pixel_format,
            format.scan,
        )
    });
    formats
}

/// The resolution classes in picker display order.
pub const FORMAT_CLASSES: [ResolutionClass; 3] = [
    ResolutionClass::Uhd,
    ResolutionClass::Hd,
    ResolutionClass::Sd,
];

/// The largest ALSA device length the form accepts.
pub const MAX_CAPTURE_ALSA_DEVICE_BYTES: usize = MAX_ALSA_DEVICE_BYTES;

#[cfg(test)]
mod tests {
    use fm_types::FrameRate;

    use super::*;
    use crate::i18n::Language;

    fn format(width: u32, height: u32, rate: (u32, u32), scan: CaptureScan) -> CaptureFormat {
        CaptureFormat {
            width,
            height,
            rate: FrameRate::new(rate.0, rate.1).unwrap(),
            pixel_format: CapturePixelFormat::Yuyv,
            scan,
        }
    }

    fn device() -> CaptureDevice {
        CaptureDevice {
            stable_key: "v4l2:usb-0000:00:14.0-1:C920".into(),
            name: "HD Pro Webcam C920".into(),
            path: "/dev/video0".into(),
            driver: "uvcvideo".into(),
            bus: "usb-0000:00:14.0-1".into(),
            audio: Some("hw:CARD=C920,DEV=0".into()),
            formats: vec![
                format(1920, 1080, (30, 1), CaptureScan::Progressive),
                format(1280, 720, (60, 1), CaptureScan::Progressive),
            ],
        }
    }

    #[test]
    fn the_form_builds_the_capture_source_and_validates_like_the_daemon() {
        let mut draft = CaptureDraft::default();
        assert_eq!(draft.config(), Err(Msg::CapReasonNoDevice.en()));
        let device = device();
        draft.select_device(&device);
        let config = draft.config().unwrap();
        assert_eq!(config.stable_key, device.stable_key);
        assert_eq!(config.settings, CaptureSettings::default());

        draft.format = Some(device.formats[1]);
        draft.audio = AudioChoice::Alsa;
        draft.alsa_device = " hw:CARD=USB,DEV=0 ".into();
        draft.loss = CaptureLossSlate::Black;
        let config = draft.config().unwrap();
        assert_eq!(
            config.settings,
            CaptureSettings {
                format: Some(device.formats[1]),
                audio: CaptureAudio::Alsa("hw:CARD=USB,DEV=0".into()),
                loss: CaptureLossSlate::Black,
            }
        );

        for bad in [
            "",
            "hw card",
            &"x".repeat(MAX_CAPTURE_ALSA_DEVICE_BYTES + 1),
        ] {
            draft.alsa_device = bad.to_owned();
            assert_eq!(draft.config(), Err(Msg::CapReasonAlsa.en()), "{bad:?}");
        }
        draft.audio = AudioChoice::None;
        assert_eq!(draft.config().unwrap().settings.audio, CaptureAudio::None);

        draft.format = Some(format(720, 576, (25, 1), CaptureScan::InterlacedTff));
        draft.filter.size = Some((1920, 1080));
        let mut other = device.clone();
        other.stable_key = "v4l2:other".into();
        draft.select_device(&other);
        assert_eq!(draft.format, None);
        assert_eq!(draft.filter, FormatFilter::default());
        draft.device = Some("\u{7}".into());
        assert_eq!(draft.config(), Err(Msg::CapReasonNoDevice.en()));
        assert_eq!(CaptureField::Alsa.label(), Msg::CapAlsaDevice);
    }

    #[test]
    fn filters_admit_matching_formats_only() {
        let interlaced = format(1920, 1080, (30_000, 1_001), CaptureScan::InterlacedTff);
        assert_eq!(interlaced.label(), "1920x1080 59.94i YUYV");
        let mut filter = FormatFilter::default();
        assert!(filter.admits(&interlaced));
        filter.rate = Some(interlaced.millihertz());
        assert!(filter.admits(&interlaced));
        filter.pixel = Some(CapturePixelFormat::Mjpeg);
        assert!(!filter.admits(&interlaced));
        filter.pixel = None;
        filter.size = Some((1280, 720));
        assert!(!filter.admits(&interlaced));
        assert_eq!(rate_text(29_970), "29.97");
        assert_eq!(rate_text(60_000), "60");
        assert!(format_hover(Locale::ENGLISH, &interlaced).contains("HD, interlaced, top field"));
        let device = device();
        assert_eq!(filter_sizes(&device), vec![(1920, 1080), (1280, 720)]);
        assert_eq!(filter_rates(&device), vec![60_000, 30_000]);
        assert_eq!(filter_pixels(&device), vec![CapturePixelFormat::Yuyv]);
        filter.rate = None;
        assert_eq!(filtered_formats(&device, filter), vec![device.formats[1]]);
    }

    #[test]
    fn suggested_names_are_the_device_name_made_unique() {
        assert_eq!(
            suggested_name(" HD Pro Webcam C920 ", &["Camera 1"]).as_deref(),
            Some("HD Pro Webcam C920")
        );
        assert_eq!(
            suggested_name("Cam", &["Cam", "Cam 2"]).as_deref(),
            Some("Cam 3")
        );
        assert_eq!(suggested_name("  ", &[]), None);
        let long = "é".repeat(MAX_INPUT_NAME_BYTES);
        assert!(suggested_name(&long, &[]).unwrap().len() <= MAX_INPUT_NAME_BYTES - 4);
    }

    #[test]
    fn the_inventory_line_names_every_state() {
        let l = Locale::ENGLISH;
        assert_eq!(inventory_line(l, None).0, l.text(Msg::CapInventoryUnknown));
        let none = CaptureInventory::default();
        assert_eq!(
            inventory_line(l, Some(&none)),
            (
                "This server has no capture backend: it cannot open cameras or capture cards"
                    .into(),
                true
            )
        );
        let mut inventory = CaptureInventory {
            backend: Some("v4l2".into()),
            error: None,
            devices: Vec::new(),
        };
        assert!(
            inventory_line(l, Some(&inventory))
                .0
                .contains("No capture devices found (v4l2)")
        );
        inventory.devices.push(device());
        assert_eq!(
            inventory_line(l, Some(&inventory)),
            ("1 capture device found (v4l2)".into(), false)
        );
        inventory.error = Some("permission denied".into());
        let (line, problem) = inventory_line(l, Some(&inventory));
        assert!(
            line.ends_with("Device scan failed: permission denied"),
            "{line}"
        );
        assert!(problem);
    }

    #[test]
    fn badges_name_each_acquisition_state_in_both_languages() {
        let spanish = Locale::new(Language::Spanish);
        let status = |state| CaptureStatus {
            state,
            ..CaptureStatus::default()
        };
        let english = |state| capture_badge(Locale::ENGLISH, &status(state)).map(|badge| badge.0);
        assert_eq!(english(CaptureSignalState::Idle), None);
        assert_eq!(english(CaptureSignalState::Starting).unwrap(), "STARTING");
        assert_eq!(english(CaptureSignalState::Live).unwrap(), "LIVE");
        assert_eq!(english(CaptureSignalState::Failed).unwrap(), "FAILED");
        let lost = capture_badge(Locale::ENGLISH, &status(CaptureSignalState::SignalLost)).unwrap();
        assert_eq!(lost, ("SIGNAL LOST".to_owned(), StreamBadgeTone::Fault));
        assert_eq!(
            capture_badge(spanish, &status(CaptureSignalState::SignalLost))
                .unwrap()
                .0,
            "SIN SEÑAL"
        );
        let entry = CaptureInputEntry {
            input: fm_protocol::WireInputId::new(core::num::NonZeroU128::new(4).unwrap()),
            config: CaptureInputConfig::new("v4l2:usb-1:C920"),
            status: CaptureStatus {
                state: CaptureSignalState::SignalLost,
                reason: Some(CaptureLossReason::Unplugged),
                format: Some(format(
                    1920,
                    1080,
                    (30_000, 1_001),
                    CaptureScan::InterlacedTff,
                )),
                audio: true,
                losses: 2,
                recoveries: 1,
                renegotiations: 3,
                last_error: Some("No such device".into()),
                ..CaptureStatus::default()
            },
        };
        let details = capture_details(Locale::ENGLISH, &entry);
        for part in [
            "Capture v4l2:usb-1:C920: SIGNAL LOST (device unplugged)",
            "1920x1080 59.94i YUYV, audio on",
            "2 losses, 1 recoveries, 3 renegotiations",
            "Last error: No such device",
        ] {
            assert!(details.contains(part), "{details}");
        }
        assert!(!details.contains('\n'), "{details}");
    }
}
