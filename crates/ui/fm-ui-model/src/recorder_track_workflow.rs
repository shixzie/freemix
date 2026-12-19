//! Recorder track map drafts and presentation (AU-010).
//!
//! The Recorder tracks window's structured drafts, validation, canonical
//! `freemix-record-track-map 1` document builder, rollover limits and loudness
//! metadata live here so any shell can edit the same maps and submit identical
//! documents. Limits are mirrored from `fm-record` and the runtime validates
//! the generated document again.

use core::fmt::Write as _;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::RECORDER_SLOT_COUNT;
use crate::health_presentation::HealthTone;
use crate::i18n::Msg;

/// Most tracks one map holds.
pub const MAX_TRACKS: usize = 32;
/// Most channels one track holds.
pub const MAX_TRACK_CHANNELS: usize = 16;
/// Most channels across every track of one map.
pub const MAX_TOTAL_CHANNELS: usize = 64;
/// Most bytes in one track name.
pub const MAX_TRACK_NAME_BYTES: usize = 64;
/// Highest bus channel a track can name.
pub const MAX_BUS_CHANNEL: u16 = 63;
/// Mirrored from `fm-record`'s track-limits document.
pub const MAX_LIMIT_SECONDS: u32 = 86_400;
/// Mirrored from `fm-record`'s track-limits document.
pub const MAX_LIMIT_BYTES: u64 = 1_099_511_627_776;

/// One recorder track map's file layout (AU-010).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecorderTrackLayout {
    /// One WAV carrying every track's channels in map order.
    Interleaved,
    /// One WAV per track.
    SplitPerTrack,
}

/// Whether a track session is recording, finished, or failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecorderTrackRecordingState {
    Recording,
    Stopped,
    Failed,
    Recovered,
}

/// One live track WAV file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecorderTrackFileState {
    Open,
    Closed,
    Failed,
    Recovered,
    Lost,
}

/// One live track file reported by the daemon.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecorderTrackFileView {
    pub path: String,
    pub bytes: u64,
    pub state: RecorderTrackFileState,
}

/// The daemon's live track-file status for one recorder slot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecorderTrackStatusView {
    pub state: RecorderTrackRecordingState,
    pub files: Vec<RecorderTrackFileView>,
}

/// A bus a recorder track can take a channel from.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum RecorderTrackBus {
    Master,
    /// Aux bus A through G, numbered 1 through 7.
    Aux(u8),
}

/// One bus channel in a recorder track, in output channel order.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct RecorderTrackSource {
    pub bus: RecorderTrackBus,
    pub channel: u16,
}

/// The project's authored track-file rollover limits (AU-010).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RecorderTrackLimitsView {
    /// Close a track file after this many seconds of audio.
    pub max_seconds: Option<u32>,
    /// Close a track file before its data reaches this many bytes.
    pub max_bytes: Option<u64>,
}

/// The project's authored track loudness metadata (AU-010), in hundredths of
/// LUFS, LU, and dBTP.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecorderTrackLoudnessView {
    pub integrated_lufs: i16,
    pub range_lu: i16,
    pub max_true_peak_dbtp: i16,
    pub max_momentary_lufs: i16,
    pub max_short_term_lufs: i16,
}

/// One recorded track in a recorder track map.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecorderTrackView {
    pub name: String,
    /// Channels in this track.
    pub channels: u16,
    /// Typed source channels in output order.
    pub source_refs: Vec<RecorderTrackSource>,
    /// Source labels in channel order, such as `master 0` or `aux A 1`.
    pub sources: Vec<String>,
}

/// A recorder slot's authored track map, as the console displays it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecorderTrackMapView {
    /// One-based recorder slot.
    pub slot: u8,
    pub layout: RecorderTrackLayout,
    pub tracks: Vec<RecorderTrackView>,
    /// Total channels across every track.
    pub channels: u16,
}

/// One track in an editable map.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrackDraft {
    pub name: String,
    pub sources: Vec<RecorderTrackSource>,
}

/// One slot's editable map.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MapDraft {
    pub layout: RecorderTrackLayout,
    pub tracks: Vec<TrackDraft>,
}

impl Default for MapDraft {
    fn default() -> Self {
        Self::stereo_master()
    }
}

impl MapDraft {
    /// A valid starter map: one stereo Master track.
    #[must_use]
    pub fn stereo_master() -> Self {
        Self {
            layout: RecorderTrackLayout::Interleaved,
            tracks: vec![TrackDraft {
                name: "Program".to_owned(),
                sources: vec![
                    RecorderTrackSource {
                        bus: RecorderTrackBus::Master,
                        channel: 0,
                    },
                    RecorderTrackSource {
                        bus: RecorderTrackBus::Master,
                        channel: 1,
                    },
                ],
            }],
        }
    }

    /// The draft for a stored slot map, or the starter map when the slot has
    /// none.
    #[must_use]
    pub fn from_view(view: Option<&RecorderTrackMapView>) -> Self {
        view.map_or_else(Self::stereo_master, |view| Self {
            layout: view.layout,
            tracks: view
                .tracks
                .iter()
                .map(|track| TrackDraft {
                    name: track.name.clone(),
                    sources: track.source_refs.clone(),
                })
                .collect(),
        })
    }

    /// Why this draft cannot become a map, if it cannot.
    #[must_use]
    pub fn problem(&self) -> Option<Msg> {
        if self.tracks.is_empty() || self.tracks.len() > MAX_TRACKS {
            return Some(Msg::RecorderTracksDraftNoTracks);
        }
        let mut names: Vec<&str> = Vec::with_capacity(self.tracks.len());
        let mut total = 0;
        for track in &self.tracks {
            if track.name.is_empty()
                || track.name.len() > MAX_TRACK_NAME_BYTES
                || track.name.trim() != track.name
                || track.name.chars().any(char::is_control)
            {
                return Some(Msg::RecorderTracksDraftName);
            }
            if names.contains(&track.name.as_str()) {
                return Some(Msg::RecorderTracksDraftDuplicateName);
            }
            names.push(&track.name);
            if track.sources.is_empty() {
                return Some(Msg::RecorderTracksDraftEmptyTrack);
            }
            if track.sources.len() > MAX_TRACK_CHANNELS {
                return Some(Msg::RecorderTracksDraftTooWide);
            }
            for (index, source) in track.sources.iter().enumerate() {
                if track.sources[..index].contains(source) {
                    return Some(Msg::RecorderTracksDraftDuplicateChannel);
                }
            }
            total += track.sources.len();
        }
        if total > MAX_TOTAL_CHANNELS {
            return Some(Msg::RecorderTracksDraftTooManyChannels);
        }
        None
    }

    /// The canonical `freemix-record-track-map 1` document for this draft.
    ///
    /// Every bus the draft uses is in the inventory with exactly the channels
    /// its tracks reach, so the document is as small as the map allows.
    #[must_use]
    pub fn to_document(&self) -> Option<String> {
        if self.problem().is_some() {
            return None;
        }
        let mut inventory: BTreeMap<RecorderTrackBus, u16> = BTreeMap::new();
        for track in &self.tracks {
            for source in &track.sources {
                let entry = inventory.entry(source.bus).or_insert(0);
                *entry = (*entry).max(source.channel.saturating_add(1));
            }
        }
        let mut document = String::from("freemix-record-track-map 1\n");
        if self.layout == RecorderTrackLayout::SplitPerTrack {
            document.push_str("layout split\n");
        }
        for (bus, channels) in &inventory {
            let _ = writeln!(document, "inventory {} {channels}", bus_token(*bus));
        }
        for track in &self.tracks {
            document.push_str("track ");
            document.push_str(&hex(track.name.as_bytes()));
            for source in &track.sources {
                let _ = write!(document, " {} {}", bus_token(source.bus), source.channel);
            }
            document.push('\n');
        }
        Some(document)
    }
}

/// The document bus token: `master` or `aux:<1..=7>`.
#[must_use]
pub fn bus_token(bus: RecorderTrackBus) -> String {
    match bus {
        RecorderTrackBus::Master => "master".to_owned(),
        RecorderTrackBus::Aux(number) => format!("aux:{number}"),
    }
}

/// The console label for a bus, such as `Aux A`.
#[must_use]
pub fn bus_label(bus: RecorderTrackBus) -> String {
    match bus {
        RecorderTrackBus::Master => "Master".to_owned(),
        RecorderTrackBus::Aux(number) => {
            let letter = char::from(b'A' + number.clamp(1, 7) - 1);
            format!("Aux {letter}")
        }
    }
}

/// Lowercase hex, the document's encoding for names.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

/// A free source channel after the track's last one, falling back to Master.
#[must_use]
pub fn next_source(sources: &[RecorderTrackSource]) -> RecorderTrackSource {
    let bus = sources
        .last()
        .map_or(RecorderTrackBus::Master, |source| source.bus);
    let start = sources
        .last()
        .filter(|source| source.bus == bus)
        .map_or(0, |source| source.channel.saturating_add(1));
    for channel in start..=MAX_BUS_CHANNEL {
        let candidate = RecorderTrackSource { bus, channel };
        if !sources.contains(&candidate) {
            return candidate;
        }
    }
    RecorderTrackSource {
        bus: RecorderTrackBus::Master,
        channel: 0,
    }
}

/// A free track name: `Track N` with the first unused `N`.
#[must_use]
pub fn next_track_name(tracks: &[TrackDraft]) -> String {
    for index in 1..=MAX_TRACKS {
        let name = format!("Track {index}");
        if !tracks.iter().any(|track| track.name == name) {
            return name;
        }
    }
    "Track".to_owned()
}

/// The project's track-file rollover limits as an editable draft.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LimitsDraft {
    pub seconds_on: bool,
    pub seconds: u32,
    pub bytes_on: bool,
    pub bytes: u64,
}

impl Default for LimitsDraft {
    fn default() -> Self {
        Self {
            seconds_on: false,
            seconds: 600,
            bytes_on: false,
            bytes: 1 << 30,
        }
    }
}

impl LimitsDraft {
    /// Seeds the editor from the project's authored limits.
    #[must_use]
    pub fn from_view(view: RecorderTrackLimitsView) -> Self {
        let mut draft = Self::default();
        if let Some(seconds) = view.max_seconds {
            draft.seconds_on = true;
            draft.seconds = seconds;
        }
        if let Some(bytes) = view.max_bytes {
            draft.bytes_on = true;
            draft.bytes = bytes;
        }
        draft
    }

    /// The authored pair; an unchecked limit is off.
    #[must_use]
    pub const fn values(self) -> (Option<u32>, Option<u64>) {
        (
            if self.seconds_on {
                Some(self.seconds)
            } else {
                None
            },
            if self.bytes_on {
                Some(self.bytes)
            } else {
                None
            },
        )
    }
}

/// The project's track loudness metadata as an editable draft (hundredths).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LoudnessDraft {
    pub on: bool,
    pub integrated: i32,
    pub range_lu: i32,
    pub true_peak: i32,
    pub momentary: i32,
    pub short_term: i32,
}

impl Default for LoudnessDraft {
    fn default() -> Self {
        Self {
            on: false,
            integrated: -2300,
            range_lu: 750,
            true_peak: -120,
            momentary: -2250,
            short_term: -2310,
        }
    }
}

impl LoudnessDraft {
    /// Seeds the editor from the project's authored loudness metadata.
    #[must_use]
    pub fn from_view(view: Option<RecorderTrackLoudnessView>) -> Self {
        let Some(view) = view else {
            return Self::default();
        };
        Self {
            on: true,
            integrated: i32::from(view.integrated_lufs),
            range_lu: i32::from(view.range_lu),
            true_peak: i32::from(view.max_true_peak_dbtp),
            momentary: i32::from(view.max_momentary_lufs),
            short_term: i32::from(view.max_short_term_lufs),
        }
    }

    /// The published view, or `None` when the document is off.
    #[must_use]
    pub fn view(self) -> Option<RecorderTrackLoudnessView> {
        self.on.then(|| RecorderTrackLoudnessView {
            integrated_lufs: clamp_i16(self.integrated),
            range_lu: clamp_i16(self.range_lu),
            max_true_peak_dbtp: clamp_i16(self.true_peak),
            max_momentary_lufs: clamp_i16(self.momentary),
            max_short_term_lufs: clamp_i16(self.short_term),
        })
    }
}

fn clamp_i16(value: i32) -> i16 {
    i16::try_from(value.clamp(i32::from(i16::MIN), i32::from(i16::MAX))).unwrap_or(0)
}

/// How often the open window asks for live file status.
pub const REFRESH_INTERVAL: Duration = Duration::from_secs(1);

/// The Recorder tracks window's state: whether it is open, one structured
/// draft per slot, the project's rollover limits and loudness metadata, and
/// when live status was last asked for.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RecorderTracksWindow {
    pub open: bool,
    /// One structured map draft per slot, seeded when the window opens.
    pub drafts: [MapDraft; RECORDER_SLOT_COUNT],
    /// The project's rollover limits, seeded when the window opens.
    pub limits: LimitsDraft,
    /// The project's loudness metadata, seeded when the window opens.
    pub loudness: LoudnessDraft,
    loaded: bool,
    last_refresh: Option<Instant>,
}

impl RecorderTracksWindow {
    /// Seeds the drafts and settings once when the open window has not loaded
    /// the replicated project data yet.
    pub fn seed_if_needed(
        &mut self,
        maps: &[Option<RecorderTrackMapView>],
        limits: RecorderTrackLimitsView,
        loudness: Option<RecorderTrackLoudnessView>,
    ) {
        if self.loaded {
            return;
        }
        for (slot, draft) in self.drafts.iter_mut().enumerate() {
            *draft = MapDraft::from_view(maps.get(slot).and_then(Option::as_ref));
        }
        self.limits = LimitsDraft::from_view(limits);
        self.loudness = LoudnessDraft::from_view(loudness);
        self.loaded = true;
    }

    /// Whether an open local-bundle window should ask for live status now,
    /// throttled to [`REFRESH_INTERVAL`].
    pub fn refresh_request(&mut self, local: bool, now: Instant) -> bool {
        if !self.open || !local {
            return false;
        }
        if self
            .last_refresh
            .is_some_and(|at| now.saturating_duration_since(at) < REFRESH_INTERVAL)
        {
            return false;
        }
        self.last_refresh = Some(now);
        true
    }

    /// Closes the window and forgets its seeded drafts and refresh time.
    pub fn close(&mut self) {
        self.open = false;
        self.loaded = false;
        self.last_refresh = None;
    }
}

/// The catalog string for a live recording state.
#[must_use]
pub const fn recording_label(state: RecorderTrackRecordingState) -> Msg {
    match state {
        RecorderTrackRecordingState::Recording => Msg::RecorderTracksStateRecording,
        RecorderTrackRecordingState::Stopped => Msg::RecorderTracksStateStopped,
        RecorderTrackRecordingState::Failed => Msg::RecorderTracksStateFailed,
        RecorderTrackRecordingState::Recovered => Msg::RecorderTracksStateRecovered,
    }
}

/// The chip tone for a live recording state.
#[must_use]
pub const fn recording_tone(state: RecorderTrackRecordingState) -> HealthTone {
    match state {
        RecorderTrackRecordingState::Recording | RecorderTrackRecordingState::Recovered => {
            HealthTone::Pending
        }
        RecorderTrackRecordingState::Stopped => HealthTone::Ready,
        RecorderTrackRecordingState::Failed => HealthTone::Fault,
    }
}

/// The catalog string for one live track file's state.
#[must_use]
pub const fn file_label(state: RecorderTrackFileState) -> Msg {
    match state {
        RecorderTrackFileState::Open => Msg::RecorderTracksFileOpen,
        RecorderTrackFileState::Closed => Msg::RecorderTracksFileClosed,
        RecorderTrackFileState::Failed => Msg::RecorderTracksFileFailed,
        RecorderTrackFileState::Recovered => Msg::RecorderTracksFileRecovered,
        RecorderTrackFileState::Lost => Msg::RecorderTracksFileLost,
    }
}

/// The catalog string for a map's file layout.
#[must_use]
pub const fn layout_label(layout: RecorderTrackLayout) -> Msg {
    match layout {
        RecorderTrackLayout::Interleaved => Msg::RecorderTracksLayoutInterleaved,
        RecorderTrackLayout::SplitPerTrack => Msg::RecorderTracksLayoutSplit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(source: RecorderTrackSource) -> String {
        format!("{} {}", bus_label(source.bus), source.channel)
    }

    #[test]
    fn the_starter_map_writes_the_canonical_document() {
        let document = MapDraft::stereo_master().to_document().unwrap();
        assert_eq!(
            document,
            "freemix-record-track-map 1\n\
             inventory master 2\n\
             track 50726f6772616d master 0 master 1\n"
        );
    }

    #[test]
    fn drafts_inventory_only_the_channels_they_reach() {
        let draft = MapDraft {
            layout: RecorderTrackLayout::SplitPerTrack,
            tracks: vec![
                TrackDraft {
                    name: "Program".to_owned(),
                    sources: vec![
                        RecorderTrackSource {
                            bus: RecorderTrackBus::Master,
                            channel: 0,
                        },
                        RecorderTrackSource {
                            bus: RecorderTrackBus::Master,
                            channel: 1,
                        },
                    ],
                },
                TrackDraft {
                    name: "Bus A".to_owned(),
                    sources: vec![RecorderTrackSource {
                        bus: RecorderTrackBus::Aux(1),
                        channel: 2,
                    }],
                },
            ],
        };
        let document = draft.to_document().unwrap();
        assert_eq!(
            document,
            "freemix-record-track-map 1\n\
             layout split\n\
             inventory master 2\n\
             inventory aux:1 3\n\
             track 50726f6772616d master 0 master 1\n\
             track 4275732041 aux:1 2\n"
        );
    }

    #[test]
    fn drafts_refuse_what_the_model_refuses() {
        let mut draft = MapDraft::stereo_master();
        assert!(draft.to_document().is_some());
        draft.tracks[0].name.clear();
        assert_eq!(draft.problem(), Some(Msg::RecorderTracksDraftName));
        draft.tracks[0].name = "Program".to_owned();
        draft.tracks[0].sources.clear();
        assert_eq!(draft.problem(), Some(Msg::RecorderTracksDraftEmptyTrack));
        draft.tracks[0].sources.push(RecorderTrackSource {
            bus: RecorderTrackBus::Master,
            channel: 0,
        });
        draft.tracks[0].sources.push(RecorderTrackSource {
            bus: RecorderTrackBus::Master,
            channel: 0,
        });
        assert_eq!(
            draft.problem(),
            Some(Msg::RecorderTracksDraftDuplicateChannel)
        );
        draft.tracks.clear();
        assert_eq!(draft.problem(), Some(Msg::RecorderTracksDraftNoTracks));
    }

    #[test]
    fn drafts_refuse_duplicate_names_wide_tracks_and_too_many_channels() {
        let mut draft = MapDraft::stereo_master();
        let mut second = draft.tracks[0].clone();
        second.name = "Program".to_owned();
        draft.tracks.push(second);
        assert_eq!(draft.problem(), Some(Msg::RecorderTracksDraftDuplicateName));
        draft.tracks[1].name = "Second".to_owned();
        let max_track_channels = u16::try_from(MAX_TRACK_CHANNELS).unwrap();
        draft.tracks[1].sources = (0..=max_track_channels)
            .map(|channel| RecorderTrackSource {
                bus: RecorderTrackBus::Master,
                channel,
            })
            .collect();
        assert_eq!(draft.problem(), Some(Msg::RecorderTracksDraftTooWide));
        draft.tracks[1].sources.truncate(MAX_TRACK_CHANNELS);
        for index in 2..5 {
            draft.tracks.push(TrackDraft {
                name: format!("Track {index}"),
                sources: (0..max_track_channels)
                    .map(|channel| RecorderTrackSource {
                        bus: RecorderTrackBus::Master,
                        channel,
                    })
                    .collect(),
            });
        }
        assert_eq!(
            draft.problem(),
            Some(Msg::RecorderTracksDraftTooManyChannels)
        );
    }

    #[test]
    fn the_next_source_skips_channels_already_used() {
        let sources = [
            RecorderTrackSource {
                bus: RecorderTrackBus::Aux(2),
                channel: 0,
            },
            RecorderTrackSource {
                bus: RecorderTrackBus::Aux(2),
                channel: 1,
            },
            RecorderTrackSource {
                bus: RecorderTrackBus::Aux(2),
                channel: 2,
            },
        ];
        assert_eq!(
            path(next_source(&sources)),
            "Aux B 3",
            "the next channel continues the last bus"
        );
        assert_eq!(path(next_source(&[])), "Master 0");
    }

    #[test]
    fn the_next_track_name_takes_the_first_free_number() {
        let tracks = vec![
            TrackDraft {
                name: "Track 1".to_owned(),
                sources: Vec::new(),
            },
            TrackDraft {
                name: "Track 3".to_owned(),
                sources: Vec::new(),
            },
        ];
        assert_eq!(next_track_name(&tracks), "Track 2");
        assert_eq!(next_track_name(&[]), "Track 1");
    }

    #[test]
    fn limit_drafts_survive_a_round_trip() {
        let view = RecorderTrackLimitsView {
            max_seconds: Some(600),
            max_bytes: Some(1 << 30),
        };
        let draft = LimitsDraft::from_view(view);
        assert_eq!(draft.values(), (Some(600), Some(1 << 30)));
        assert!(draft.seconds_on);
        assert!(draft.bytes_on);
        let off = LimitsDraft::from_view(RecorderTrackLimitsView::default());
        assert_eq!(off.values(), (None, None));
        assert!(!off.seconds_on);
        assert!(!off.bytes_on);
    }

    #[test]
    fn loudness_drafts_round_trip_and_clamp() {
        let view = RecorderTrackLoudnessView {
            integrated_lufs: -2300,
            range_lu: 750,
            max_true_peak_dbtp: -120,
            max_momentary_lufs: -2250,
            max_short_term_lufs: -2310,
        };
        let draft = LoudnessDraft::from_view(Some(view));
        assert!(draft.on);
        assert_eq!(draft.view(), Some(view));
        let mut clamped = draft;
        clamped.integrated = 100_000;
        clamped.range_lu = -100_000;
        let view = clamped.view().unwrap();
        assert_eq!(view.integrated_lufs, i16::MAX);
        assert_eq!(view.range_lu, i16::MIN);
        let off = LoudnessDraft::from_view(None);
        assert!(!off.on);
        assert_eq!(off.view(), None);
    }

    #[test]
    fn drafts_seed_from_a_stored_map() {
        let view = RecorderTrackMapView {
            slot: 1,
            layout: RecorderTrackLayout::SplitPerTrack,
            channels: 3,
            tracks: vec![RecorderTrackView {
                name: "Bus A".to_owned(),
                channels: 1,
                source_refs: vec![RecorderTrackSource {
                    bus: RecorderTrackBus::Aux(1),
                    channel: 2,
                }],
                sources: vec!["aux A 2".to_owned()],
            }],
        };
        let draft = MapDraft::from_view(Some(&view));
        assert_eq!(draft.layout, RecorderTrackLayout::SplitPerTrack);
        assert_eq!(draft.tracks[0].name, "Bus A");
        assert_eq!(draft.tracks[0].sources, view.tracks[0].source_refs);
        assert_eq!(MapDraft::from_view(None), MapDraft::stereo_master());
    }

    #[test]
    fn window_seeds_once_throttles_refreshes_and_closes() {
        let mut window = RecorderTracksWindow::default();
        let now = Instant::now();
        assert!(!window.refresh_request(true, now));
        window.open = true;
        let map = RecorderTrackMapView {
            slot: 1,
            layout: RecorderTrackLayout::SplitPerTrack,
            tracks: vec![RecorderTrackView {
                name: "Dialogue".into(),
                channels: 1,
                source_refs: vec![RecorderTrackSource {
                    bus: RecorderTrackBus::Master,
                    channel: 0,
                }],
                sources: vec!["master 0".into()],
            }],
            channels: 1,
        };
        let maps = [Some(map), None];
        let limits = RecorderTrackLimitsView {
            max_seconds: Some(120),
            max_bytes: None,
        };
        let loudness = RecorderTrackLoudnessView {
            integrated_lufs: -2300,
            range_lu: 750,
            max_true_peak_dbtp: -120,
            max_momentary_lufs: -2250,
            max_short_term_lufs: -2310,
        };
        window.seed_if_needed(&maps, limits, Some(loudness));
        assert_eq!(window.drafts[0].layout, RecorderTrackLayout::SplitPerTrack);
        assert_eq!(window.drafts[1].layout, RecorderTrackLayout::Interleaved);
        assert!(window.limits.seconds_on);
        assert_eq!(window.limits.values(), (Some(120), None));
        assert!(window.loudness.on);
        window.drafts[0].layout = RecorderTrackLayout::Interleaved;
        window.limits.seconds = 30;
        window.seed_if_needed(&maps, limits, Some(loudness));
        assert_eq!(window.drafts[0].layout, RecorderTrackLayout::Interleaved);
        assert_eq!(window.limits.seconds, 30);

        assert!(window.refresh_request(true, now));
        assert!(!window.refresh_request(true, now + Duration::from_millis(500)));
        assert!(!window.refresh_request(false, now + REFRESH_INTERVAL));
        assert!(window.refresh_request(true, now + REFRESH_INTERVAL));
        window.close();
        assert!(!window.open);
        assert!(!window.refresh_request(true, now + REFRESH_INTERVAL * 2));
        window.open = true;
        window.seed_if_needed(&maps, limits, Some(loudness));
        assert_eq!(window.drafts[0].layout, RecorderTrackLayout::SplitPerTrack);
        assert_eq!(window.limits.seconds, 120);
    }

    #[test]
    fn labels_and_tones_cover_every_state() {
        assert_eq!(bus_token(RecorderTrackBus::Master), "master");
        assert_eq!(bus_token(RecorderTrackBus::Aux(7)), "aux:7");
        assert_eq!(bus_label(RecorderTrackBus::Master), "Master");
        assert_eq!(bus_label(RecorderTrackBus::Aux(1)), "Aux A");
        assert_eq!(bus_label(RecorderTrackBus::Aux(99)), "Aux G");
        assert_eq!(hex(&[0x50, 0x00, 0xff]), "5000ff");
        assert_eq!(
            layout_label(RecorderTrackLayout::Interleaved),
            Msg::RecorderTracksLayoutInterleaved
        );
        assert_eq!(
            layout_label(RecorderTrackLayout::SplitPerTrack),
            Msg::RecorderTracksLayoutSplit
        );
        assert_eq!(
            recording_label(RecorderTrackRecordingState::Recording),
            Msg::RecorderTracksStateRecording
        );
        assert_eq!(
            recording_label(RecorderTrackRecordingState::Stopped),
            Msg::RecorderTracksStateStopped
        );
        assert_eq!(
            recording_label(RecorderTrackRecordingState::Failed),
            Msg::RecorderTracksStateFailed
        );
        assert_eq!(
            recording_label(RecorderTrackRecordingState::Recovered),
            Msg::RecorderTracksStateRecovered
        );
        assert_eq!(
            recording_tone(RecorderTrackRecordingState::Recording),
            HealthTone::Pending
        );
        assert_eq!(
            recording_tone(RecorderTrackRecordingState::Recovered),
            HealthTone::Pending
        );
        assert_eq!(
            recording_tone(RecorderTrackRecordingState::Stopped),
            HealthTone::Ready
        );
        assert_eq!(
            recording_tone(RecorderTrackRecordingState::Failed),
            HealthTone::Fault
        );
        assert_eq!(
            file_label(RecorderTrackFileState::Open),
            Msg::RecorderTracksFileOpen
        );
        assert_eq!(
            file_label(RecorderTrackFileState::Closed),
            Msg::RecorderTracksFileClosed
        );
        assert_eq!(
            file_label(RecorderTrackFileState::Failed),
            Msg::RecorderTracksFileFailed
        );
        assert_eq!(
            file_label(RecorderTrackFileState::Recovered),
            Msg::RecorderTracksFileRecovered
        );
        assert_eq!(
            file_label(RecorderTrackFileState::Lost),
            Msg::RecorderTracksFileLost
        );
    }
}
