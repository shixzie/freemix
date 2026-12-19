//! Toolkit-free monitor and preview picture state.
//!
//! A [`FrameStore`] keeps the newest picture per slot (`MonitorTap` for the
//! Program and Preview monitors, or any caller-defined slot such as a
//! multiview or title-preview slot), tracks each picture's epoch, source and
//! sequence identity, classifies its display state, and bounds the bytes
//! queued for texture upload. Freshness age is always supplied by the caller
//! in milliseconds; this module never reads a clock and never depends on a UI
//! toolkit.

use core::cmp::Ordering;
use core::fmt;
use std::collections::BTreeMap;
use std::sync::Arc;

use fm_protocol::{MonitorFrameOrigin, MonitorImage, MonitorTap, WireInputId};

/// A complete picture at or beyond this age, in caller-supplied milliseconds,
/// is stale.
pub const MONITOR_STALE_AFTER_MS: u64 = 1_000;

/// Largest decoded `RGBA8` buffer of one protocol monitor frame (640x360).
pub const MAX_MONITOR_FRAME_RGBA_BYTES: usize = 640 * 360 * 4;

/// Default upload budget: room for both maximum-size monitor taps at once.
pub const DEFAULT_UPLOAD_BYTE_BUDGET: usize = 2 * MAX_MONITOR_FRAME_RGBA_BYTES;

/// The identity a frame carries for one slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameIdentity<S = WireInputId> {
    /// Connection/server epoch that produced the frame.
    pub epoch: u64,
    /// Routed source the picture was produced from.
    pub source: S,
    /// Per-slot sequence, strictly increasing within one epoch.
    pub sequence: u64,
}

/// One incoming picture before it is stored.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FramePicture<S = WireInputId> {
    pub identity: FrameIdentity<S>,
    pub origin: MonitorFrameOrigin,
    pub width: u16,
    pub height: u16,
    pub rgba: Arc<[u8]>,
    /// Engine frame the picture depicts, when known; zero otherwise.
    pub engine_frame: u64,
    /// Whether the caller finished assembling the picture. The store also
    /// verifies the pixel buffer length before treating it as complete.
    pub complete: bool,
}

impl<S> FramePicture<S> {
    /// Creates an incoming picture whose completeness is inferred from
    /// `width`, `height`, and the `RGBA8` buffer length.
    #[must_use]
    pub fn new(
        identity: FrameIdentity<S>,
        origin: MonitorFrameOrigin,
        width: u16,
        height: u16,
        rgba: Arc<[u8]>,
        engine_frame: u64,
    ) -> Self {
        let complete = pixels_complete(width, height, rgba.len());
        Self {
            identity,
            origin,
            width,
            height,
            rgba,
            engine_frame,
            complete,
        }
    }

    /// Overrides the completeness flag, for example to retain an
    /// explicitly incomplete assembly.
    #[must_use]
    pub const fn with_complete(mut self, complete: bool) -> Self {
        self.complete = complete;
        self
    }

    /// Whether the buffer has non-zero dimensions and exactly the `RGBA8`
    /// byte count.
    #[must_use]
    pub fn pixels_complete(&self) -> bool {
        pixels_complete(self.width, self.height, self.rgba.len())
    }
}

impl FramePicture<WireInputId> {
    /// Converts a decoded protocol monitor image into a picture for `epoch`.
    #[must_use]
    pub fn from_monitor_image(epoch: u64, image: MonitorImage) -> Self {
        let MonitorImage {
            tap: _,
            sequence,
            frame,
            input,
            origin,
            width,
            height,
            rgba,
        } = image;
        let complete = pixels_complete(width, height, rgba.len());
        Self {
            identity: FrameIdentity {
                epoch,
                source: input,
                sequence,
            },
            origin,
            width,
            height,
            rgba,
            engine_frame: frame,
            complete,
        }
    }

    /// Converts a decoded protocol monitor image into a picture for `epoch`,
    /// sharing the image's pixel buffer.
    #[must_use]
    pub fn from_monitor_image_ref(epoch: u64, image: &MonitorImage) -> Self {
        let complete = pixels_complete(image.width, image.height, image.rgba.len());
        Self {
            identity: FrameIdentity {
                epoch,
                source: image.input,
                sequence: image.sequence,
            },
            origin: image.origin,
            width: image.width,
            height: image.height,
            rgba: Arc::clone(&image.rgba),
            engine_frame: image.frame,
            complete,
        }
    }
}

/// One stored picture with its arrival timestamp in caller-supplied
/// milliseconds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredFrame<S = WireInputId> {
    pub identity: FrameIdentity<S>,
    pub origin: MonitorFrameOrigin,
    pub width: u16,
    pub height: u16,
    pub rgba: Arc<[u8]>,
    pub engine_frame: u64,
    /// Whether the stored picture is complete and well formed.
    pub complete: bool,
    /// Caller-supplied time at which this picture was accepted.
    pub received_at_ms: u64,
}

impl<S> StoredFrame<S> {
    /// Freshness age at `now_ms`, saturating at zero if time moves backwards.
    #[must_use]
    pub const fn age_ms(&self, now_ms: u64) -> u64 {
        now_ms.saturating_sub(self.received_at_ms)
    }

    /// Whether the picture has reached [`MONITOR_STALE_AFTER_MS`].
    #[must_use]
    pub const fn is_stale(&self, now_ms: u64) -> bool {
        FrameState::age_is_stale(self.age_ms(now_ms))
    }

    /// Size of the stored `RGBA8` buffer in bytes.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }

    /// Whether two frames share the same decoded pixel allocation, so a
    /// renderer can skip re-uploading an unchanged buffer.
    #[must_use]
    pub fn shares_pixels(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.rgba, &other.rgba)
    }
}

/// Distinct display classification for one slot.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FrameState {
    /// No connection/epoch is active.
    Disconnected,
    /// Connected, but no complete picture is stored for the slot.
    Unavailable,
    /// A fresh, complete simulated picture is stored.
    Simulated,
    /// The stored picture is stale or predates the expected epoch/source.
    Stale,
    /// A fresh, complete native picture is stored.
    Current,
}

impl FrameState {
    /// Whether the state should paint a current picture at full brightness.
    #[must_use]
    pub const fn is_live(self) -> bool {
        matches!(self, Self::Simulated | Self::Current)
    }

    /// Whether the state is stale.
    #[must_use]
    pub const fn is_stale(self) -> bool {
        matches!(self, Self::Stale)
    }

    /// Whether a picture (fresh or stale) is available for dimmed display.
    #[must_use]
    pub const fn has_picture(self) -> bool {
        matches!(self, Self::Simulated | Self::Stale | Self::Current)
    }

    /// Whether a picture age in caller-supplied milliseconds has reached
    /// [`MONITOR_STALE_AFTER_MS`].
    #[must_use]
    pub const fn age_is_stale(age_ms: u64) -> bool {
        age_ms >= MONITOR_STALE_AFTER_MS
    }

    /// Classifies one delivered picture from its origin, source, realized
    /// source, and age in caller-supplied milliseconds.
    ///
    /// A picture at or beyond [`MONITOR_STALE_AFTER_MS`] is stale. A simulated
    /// picture must show the realized source; a native picture is read back
    /// from the compositor's own output and carries the realized source by
    /// construction.
    #[must_use]
    pub fn from_picture(
        origin: MonitorFrameOrigin,
        source: WireInputId,
        realized_source: Option<WireInputId>,
        age_ms: u64,
    ) -> Self {
        let simulated = origin == MonitorFrameOrigin::Simulated;
        if Self::age_is_stale(age_ms) || (simulated && realized_source != Some(source)) {
            Self::Stale
        } else if simulated {
            Self::Simulated
        } else {
            Self::Current
        }
    }
}

/// Classification plus the newest stored picture's metadata for one slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameStatus {
    pub state: FrameState,
    /// Origin of the newest stored picture, even when stale or incomplete.
    pub origin: Option<MonitorFrameOrigin>,
    pub sequence: Option<u64>,
    /// Freshness age in caller-supplied milliseconds, when a picture exists.
    pub age_ms: Option<u64>,
    /// Whether the newest stored picture is complete.
    pub complete: bool,
}

impl FrameStatus {
    /// Whether the stored picture's origin is simulated, so a stale simulated
    /// picture can still carry its `SIM` badge.
    #[must_use]
    pub const fn is_simulated(&self) -> bool {
        matches!(self.origin, Some(MonitorFrameOrigin::Simulated))
    }
}

/// Classification and dimensions of one monitor tap.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MonitorTapStatus {
    pub status: FrameStatus,
    pub width: u16,
    pub height: u16,
}

impl MonitorTapStatus {
    /// Reads one tap's classification and latest dimensions from `frames`.
    #[must_use]
    pub fn from_frames(frames: &MonitorFrames, tap: MonitorTap, now_ms: u64) -> Self {
        let (width, height) = frames.latest_dimensions(tap).unwrap_or((0, 0));
        Self {
            status: frames.status(tap, now_ms),
            width,
            height,
        }
    }
}

/// Why an incoming picture did not become the slot's newest picture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameRejection {
    /// The store has no active connection.
    Disconnected,
    /// The frame belongs to a different connection/server epoch.
    EpochMismatch { expected: u64, actual: u64 },
    /// The frame belongs to a source other than the slot's expected source.
    SourceMismatch,
    /// The frame's sequence is older than the stored sequence.
    StaleSequence { sequence: u64, latest: u64 },
    /// The frame repeats the stored sequence.
    DuplicateSequence { sequence: u64 },
    /// The frame is complete but would exceed the bounded upload buffer.
    UploadBudgetExceeded {
        frame_bytes: usize,
        used_bytes: usize,
        budget: usize,
    },
}

impl fmt::Display for FrameRejection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disconnected => formatter.write_str("monitor frames are disconnected"),
            Self::EpochMismatch { expected, actual } => {
                write!(
                    formatter,
                    "frame epoch {actual} does not match connection epoch {expected}"
                )
            }
            Self::SourceMismatch => formatter.write_str("frame source does not match slot source"),
            Self::StaleSequence { sequence, latest } => {
                write!(
                    formatter,
                    "frame sequence {sequence} is older than stored sequence {latest}"
                )
            }
            Self::DuplicateSequence { sequence } => {
                write!(
                    formatter,
                    "frame sequence {sequence} repeats the stored sequence"
                )
            }
            Self::UploadBudgetExceeded {
                frame_bytes,
                used_bytes,
                budget,
            } => write!(
                formatter,
                "frame upload of {frame_bytes} bytes with {used_bytes} bytes buffered exceeds the {budget}-byte budget"
            ),
        }
    }
}

impl std::error::Error for FrameRejection {}

/// Whether an accepted frame was queued for upload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IngestOutcome {
    /// The newest frame is complete and queued for texture upload.
    Queued,
    /// The newest frame is incomplete, so the slot is unavailable and no old
    /// upload remains queued.
    Incomplete,
}

impl IngestOutcome {
    /// Whether the accepted picture was queued for upload.
    #[must_use]
    pub const fn is_queued(self) -> bool {
        matches!(self, Self::Queued)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SlotState<S> {
    latest: Option<StoredFrame<S>>,
    expected_source: Option<S>,
    last_sequence: Option<u64>,
}

impl<S> Default for SlotState<S> {
    fn default() -> Self {
        Self {
            latest: None,
            expected_source: None,
            last_sequence: None,
        }
    }
}

/// Newest picture per slot with bounded pending uploads.
///
/// `K` keys the slot (for example `MonitorTap` or a multiview slot number) and
/// `S` identifies the source (usually `WireInputId`). Ingest rejects frames
/// from an inactive connection, a different epoch, an unexpected source, or a
/// stale/duplicate sequence. Each slot keeps only its newest picture, and at
/// most one complete picture per slot waits in the upload buffer within
/// [`FrameStore::upload_byte_budget`]. Disconnecting or changing epoch clears
/// stored pictures and pending uploads; changing a slot's source removes its
/// pending upload and turns the old picture stale until a frame for the new
/// source arrives.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrameStore<K, S = WireInputId> {
    connected: bool,
    epoch: Option<u64>,
    slots: BTreeMap<K, SlotState<S>>,
    uploads: BTreeMap<K, StoredFrame<S>>,
    upload_bytes: usize,
    upload_budget: usize,
}

/// The concrete store for the protocol's Program and Preview monitor taps.
pub type MonitorFrames = FrameStore<MonitorTap, WireInputId>;

impl<K, S> FrameStore<K, S> {
    /// Creates an empty disconnected store with a bounded upload byte budget.
    #[must_use]
    pub fn new(upload_byte_budget: usize) -> Self {
        Self {
            connected: false,
            epoch: None,
            slots: BTreeMap::new(),
            uploads: BTreeMap::new(),
            upload_bytes: 0,
            upload_budget: upload_byte_budget,
        }
    }

    /// Whether a connection/epoch is active.
    #[must_use]
    pub const fn is_connected(&self) -> bool {
        self.connected
    }

    /// The active connection epoch, if connected.
    #[must_use]
    pub const fn epoch(&self) -> Option<u64> {
        self.epoch
    }

    /// Maximum bytes allowed in queued uploads.
    #[must_use]
    pub const fn upload_byte_budget(&self) -> usize {
        self.upload_budget
    }
}

impl<K, S> Default for FrameStore<K, S> {
    fn default() -> Self {
        Self::new(DEFAULT_UPLOAD_BYTE_BUDGET)
    }
}

impl<K: Copy + Ord, S: Copy + Eq> FrameStore<K, S> {
    /// Enters `epoch` and marks the store connected.
    ///
    /// Connecting while already connected to the same epoch is a no-op.
    /// Disconnecting or entering another epoch clears every stored picture,
    /// sequence floor, source expectation, and pending upload.
    pub fn connect(&mut self, epoch: u64) {
        if self.connected && self.epoch == Some(epoch) {
            return;
        }
        self.connected = true;
        self.epoch = Some(epoch);
        self.slots.clear();
        self.uploads.clear();
        self.upload_bytes = 0;
    }

    /// Leaves the current connection, clearing every picture and pending
    /// upload so an old frame cannot survive a reconnect.
    pub fn disconnect(&mut self) {
        self.connected = false;
        self.epoch = None;
        self.slots.clear();
        self.uploads.clear();
        self.upload_bytes = 0;
    }

    /// Sets the expected source for `slot`, returning whether it changed.
    ///
    /// When `source` differs from the current expectation, any pending upload
    /// for the slot is discarded immediately; the old stored picture remains
    /// visible as [`FrameState::Stale`] until a newer frame for `source`
    /// arrives. An unchanged expectation keeps the stored picture and pending
    /// upload.
    pub fn set_source(&mut self, slot: K, source: S) -> bool {
        let changed = {
            let state = self.slots.entry(slot).or_default();
            let changed = state.expected_source != Some(source);
            if changed {
                state.expected_source = Some(source);
            }
            changed
        };
        if changed {
            drop(self.remove_pending_upload(slot));
        }
        changed
    }

    /// Removes a slot's pictures, expectation, sequence floor, and pending
    /// upload, returning whether anything was stored.
    pub fn remove_slot(&mut self, slot: K) -> bool {
        let had_state = self.slots.remove(&slot).is_some();
        let had_upload = self.remove_pending_upload(slot).is_some();
        had_state || had_upload
    }

    /// Stores `picture` as the slot's newest picture.
    ///
    /// A complete picture replaces any pending upload for the same slot so
    /// the newest frame wins, and is queued for upload within the byte budget.
    /// An incomplete picture still replaces the stored picture and clears any
    /// older pending upload, but is not queued.
    ///
    /// # Errors
    ///
    /// Returns [`FrameRejection`] when the store is disconnected, the frame's
    /// epoch or source differs from the store/slot, its sequence is stale or
    /// duplicate, or a complete frame would exceed the upload byte budget.
    pub fn ingest(
        &mut self,
        slot: K,
        picture: FramePicture<S>,
        now_ms: u64,
    ) -> Result<IngestOutcome, FrameRejection> {
        if !self.connected {
            return Err(FrameRejection::Disconnected);
        }
        let Some(epoch) = self.epoch else {
            return Err(FrameRejection::Disconnected);
        };
        if picture.identity.epoch != epoch {
            return Err(FrameRejection::EpochMismatch {
                expected: epoch,
                actual: picture.identity.epoch,
            });
        }
        let existing = self.slots.get(&slot);
        if let Some(expected) = existing.and_then(|state| state.expected_source)
            && expected != picture.identity.source
        {
            return Err(FrameRejection::SourceMismatch);
        }
        if let Some(latest) = existing.and_then(|state| state.last_sequence) {
            match picture.identity.sequence.cmp(&latest) {
                Ordering::Less => {
                    return Err(FrameRejection::StaleSequence {
                        sequence: picture.identity.sequence,
                        latest,
                    });
                }
                Ordering::Equal => {
                    return Err(FrameRejection::DuplicateSequence { sequence: latest });
                }
                Ordering::Greater => {}
            }
        }

        let complete = picture.complete && picture.pixels_complete();
        let previous_pending_bytes = self
            .uploads
            .get(&slot)
            .map_or(0, |stored| stored.rgba.len());
        if complete {
            let replaced_bytes = self.upload_bytes.saturating_sub(previous_pending_bytes);
            let fits = picture.rgba.len() <= self.upload_budget
                && replaced_bytes
                    .checked_add(picture.rgba.len())
                    .is_some_and(|used| used <= self.upload_budget);
            if !fits {
                return Err(FrameRejection::UploadBudgetExceeded {
                    frame_bytes: picture.rgba.len(),
                    used_bytes: self.upload_bytes,
                    budget: self.upload_budget,
                });
            }
        }

        let stored = StoredFrame {
            identity: picture.identity,
            origin: picture.origin,
            width: picture.width,
            height: picture.height,
            rgba: picture.rgba,
            engine_frame: picture.engine_frame,
            complete,
            received_at_ms: now_ms,
        };
        {
            let state = self.slots.entry(slot).or_default();
            state.last_sequence = Some(stored.identity.sequence);
            state.latest = Some(stored.clone());
        }
        drop(self.remove_pending_upload(slot));
        if complete {
            self.upload_bytes = self.upload_bytes.saturating_add(stored.rgba.len());
            self.uploads.insert(slot, stored);
            Ok(IngestOutcome::Queued)
        } else {
            Ok(IngestOutcome::Incomplete)
        }
    }

    /// Classifies the slot's current display state at `now_ms`.
    #[must_use]
    pub fn classify(&self, slot: K, now_ms: u64) -> FrameState {
        if !self.connected || self.epoch.is_none() {
            return FrameState::Disconnected;
        }
        let Some(state) = self.slots.get(&slot) else {
            return FrameState::Unavailable;
        };
        let Some(frame) = state.latest.as_ref() else {
            return FrameState::Unavailable;
        };
        if !frame.complete {
            return FrameState::Unavailable;
        }
        if Some(frame.identity.epoch) != self.epoch {
            return FrameState::Stale;
        }
        if state
            .expected_source
            .is_some_and(|expected| expected != frame.identity.source)
        {
            return FrameState::Stale;
        }
        if frame.is_stale(now_ms) {
            return FrameState::Stale;
        }
        if frame.origin == MonitorFrameOrigin::Simulated {
            FrameState::Simulated
        } else {
            FrameState::Current
        }
    }

    /// Classifies the slot and reports the newest stored picture's metadata.
    #[must_use]
    pub fn status(&self, slot: K, now_ms: u64) -> FrameStatus {
        let state = self.classify(slot, now_ms);
        let latest = self
            .slots
            .get(&slot)
            .and_then(|slot_state| slot_state.latest.as_ref());
        FrameStatus {
            state,
            origin: latest.map(|frame| frame.origin),
            sequence: latest.map(|frame| frame.identity.sequence),
            age_ms: latest.map(|frame| frame.age_ms(now_ms)),
            complete: latest.is_some_and(|frame| frame.complete),
        }
    }

    /// The newest stored picture for `slot`, even if stale or incomplete.
    #[must_use]
    pub fn latest(&self, slot: K) -> Option<&StoredFrame<S>> {
        self.slots.get(&slot)?.latest.as_ref()
    }

    /// Freshness age of `slot`'s newest picture at `now_ms`.
    #[must_use]
    pub fn age_ms(&self, slot: K, now_ms: u64) -> Option<u64> {
        self.latest(slot).map(|frame| frame.age_ms(now_ms))
    }

    /// Dimensions of the newest complete picture for `slot`, if any.
    #[must_use]
    pub fn latest_dimensions(&self, slot: K) -> Option<(u16, u16)> {
        let frame = self.latest(slot)?;
        (frame.complete && frame.width > 0 && frame.height > 0)
            .then_some((frame.width, frame.height))
    }

    /// The expected source for `slot`, if routing was set.
    #[must_use]
    pub fn expected_source(&self, slot: K) -> Option<S> {
        self.slots.get(&slot)?.expected_source
    }

    /// The pending upload picture for `slot`, if a complete newest frame is
    /// waiting to be uploaded.
    #[must_use]
    pub fn pending_upload(&self, slot: K) -> Option<&StoredFrame<S>> {
        self.uploads.get(&slot)
    }

    /// Removes and returns the pending upload for `slot`, releasing its bytes
    /// from the upload budget.
    pub fn take_upload(&mut self, slot: K) -> Option<StoredFrame<S>> {
        self.remove_pending_upload(slot)
    }

    /// Every pending upload in slot order.
    pub fn pending_uploads(&self) -> impl Iterator<Item = (K, &StoredFrame<S>)> + '_ {
        self.uploads.iter().map(|(slot, frame)| (*slot, frame))
    }

    /// Number of slots with a pending upload.
    #[must_use]
    pub fn pending_upload_count(&self) -> usize {
        self.uploads.len()
    }

    /// Bytes currently accounted to pending uploads.
    #[must_use]
    pub const fn pending_upload_bytes(&self) -> usize {
        self.upload_bytes
    }

    fn remove_pending_upload(&mut self, slot: K) -> Option<StoredFrame<S>> {
        let frame = self.uploads.remove(&slot)?;
        self.upload_bytes = self.upload_bytes.saturating_sub(frame.rgba.len());
        Some(frame)
    }
}

impl FrameStore<MonitorTap, WireInputId> {
    /// Stores a decoded protocol monitor image under its tap.
    ///
    /// # Errors
    ///
    /// Returns [`FrameRejection`] using the same epoch, source, sequence, and
    /// upload-budget rules as [`FrameStore::ingest`].
    pub fn ingest_monitor_image(
        &mut self,
        epoch: u64,
        image: MonitorImage,
        now_ms: u64,
    ) -> Result<IngestOutcome, FrameRejection> {
        let tap = image.tap;
        self.ingest(tap, FramePicture::from_monitor_image(epoch, image), now_ms)
    }

    /// Replaces any connection with a connected monitor session at
    /// `view_epoch`, or epoch `1` while connected before a view epoch is
    /// known. Stored pictures, sequence floors, source expectations and
    /// pending uploads are cleared; the active epoch is returned.
    pub fn connect_monitor_session(&mut self, view_epoch: Option<u64>) -> u64 {
        let epoch = view_epoch.unwrap_or(1);
        if self.connected {
            self.disconnect();
        }
        self.connect(epoch);
        epoch
    }

    /// Routes each monitor tap to its realized source, leaving a tap without
    /// a routed source unchanged.
    pub fn route_monitor_sources(&mut self, sources: [Option<WireInputId>; 2]) {
        for tap in MonitorTap::ALL {
            if let Some(source) = sources[tap.index()] {
                let _ = self.set_source(tap, source);
            }
        }
    }

    /// Dimensions of the newest complete Program picture, else the newest
    /// complete Preview picture.
    #[must_use]
    pub fn program_or_preview_dimensions(&self) -> Option<(u16, u16)> {
        [MonitorTap::Program, MonitorTap::Preview]
            .into_iter()
            .find_map(|tap| self.latest_dimensions(tap))
    }

    /// Whether either tap's newest stored picture has `origin`.
    #[must_use]
    pub fn any_latest_origin(&self, origin: MonitorFrameOrigin) -> bool {
        MonitorTap::ALL
            .into_iter()
            .any(|tap| self.latest(tap).is_some_and(|frame| frame.origin == origin))
    }

    /// Whether either tap stores a complete picture, even if stale.
    #[must_use]
    pub fn has_complete_picture(&self) -> bool {
        MonitorTap::ALL
            .into_iter()
            .any(|tap| self.latest(tap).is_some_and(|frame| frame.complete))
    }
}

fn pixels_complete(width: u16, height: u16, rgba_len: usize) -> bool {
    width != 0
        && height != 0
        && usize::from(width)
            .checked_mul(usize::from(height))
            .and_then(|pixels| pixels.checked_mul(4))
            == Some(rgba_len)
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::{MAX_MONITOR_FRAME_HEIGHT, MAX_MONITOR_FRAME_WIDTH};

    use super::*;

    fn input(id: u128) -> WireInputId {
        WireInputId::new(NonZeroU128::new(id).unwrap())
    }

    fn rgba(bytes: usize) -> Arc<[u8]> {
        Arc::from(vec![0_u8; bytes])
    }

    fn picture(
        epoch: u64,
        source: WireInputId,
        sequence: u64,
        origin: MonitorFrameOrigin,
        width: u16,
        height: u16,
    ) -> FramePicture<WireInputId> {
        let bytes = usize::from(width) * usize::from(height) * 4;
        FramePicture::new(
            FrameIdentity {
                epoch,
                source,
                sequence,
            },
            origin,
            width,
            height,
            rgba(bytes),
            sequence * 10,
        )
    }

    fn connected_frames(budget: usize) -> MonitorFrames {
        let mut frames = MonitorFrames::new(budget);
        frames.connect(7);
        assert!(frames.set_source(MonitorTap::Program, input(1)));
        assert!(frames.set_source(MonitorTap::Preview, input(2)));
        frames
    }

    fn monitor_image(tap: MonitorTap, sequence: u64, bytes: usize) -> MonitorImage {
        MonitorImage {
            tap,
            sequence,
            frame: 99,
            input: input(1),
            origin: MonitorFrameOrigin::Simulated,
            width: 2,
            height: 1,
            rgba: rgba(bytes),
        }
    }

    #[test]
    fn protocol_bounds_match_upload_limits() {
        assert_eq!(
            MAX_MONITOR_FRAME_RGBA_BYTES,
            usize::from(MAX_MONITOR_FRAME_WIDTH) * usize::from(MAX_MONITOR_FRAME_HEIGHT) * 4
        );
        assert_eq!(DEFAULT_UPLOAD_BYTE_BUDGET, 2 * MAX_MONITOR_FRAME_RGBA_BYTES);
        assert_eq!(
            MonitorFrames::default().upload_byte_budget(),
            DEFAULT_UPLOAD_BYTE_BUDGET
        );
        assert_eq!(MONITOR_STALE_AFTER_MS, 1_000);
    }

    #[test]
    fn per_tap_latest_picture_is_independent_and_keyed_by_tap() {
        let mut frames = connected_frames(DEFAULT_UPLOAD_BYTE_BUDGET);
        assert_eq!(
            frames.classify(MonitorTap::Program, 100),
            FrameState::Unavailable
        );
        assert_eq!(
            frames.classify(MonitorTap::Preview, 100),
            FrameState::Unavailable
        );

        let outcome = frames
            .ingest(
                MonitorTap::Program,
                picture(7, input(1), 1, MonitorFrameOrigin::Simulated, 2, 1),
                100,
            )
            .unwrap();
        assert_eq!(outcome, IngestOutcome::Queued);
        assert!(outcome.is_queued());
        assert_eq!(
            frames.classify(MonitorTap::Program, 100),
            FrameState::Simulated
        );
        assert_eq!(
            frames.classify(MonitorTap::Preview, 100),
            FrameState::Unavailable
        );

        frames
            .ingest(
                MonitorTap::Preview,
                picture(7, input(2), 1, MonitorFrameOrigin::Native, 2, 1),
                110,
            )
            .unwrap();
        let program = frames.latest(MonitorTap::Program).unwrap();
        let preview = frames.latest(MonitorTap::Preview).unwrap();
        assert_eq!(program.identity.sequence, 1);
        assert_eq!(program.identity.source, input(1));
        assert_eq!(program.engine_frame, 10);
        assert_eq!(preview.identity.sequence, 1);
        assert_eq!(preview.identity.source, input(2));
        assert_eq!(preview.received_at_ms, 110);
        assert_eq!(
            frames.classify(MonitorTap::Preview, 110),
            FrameState::Current
        );
        assert_eq!(
            frames.ingest(
                MonitorTap::Preview,
                picture(7, input(2), 1, MonitorFrameOrigin::Native, 2, 1),
                120,
            ),
            Err(FrameRejection::DuplicateSequence { sequence: 1 })
        );
        assert_eq!(frames.latest_dimensions(MonitorTap::Program), Some((2, 1)));
        assert_eq!(frames.expected_source(MonitorTap::Program), Some(input(1)));
    }

    #[test]
    fn generic_slots_key_multiview_or_other_slots() {
        let mut slots: FrameStore<u8, u64> = FrameStore::new(64);
        slots.connect(9);
        assert!(slots.set_source(2, 20));
        assert!(!slots.set_source(2, 20));
        let frame = FramePicture::new(
            FrameIdentity {
                epoch: 9,
                source: 20,
                sequence: 1,
            },
            MonitorFrameOrigin::Native,
            1,
            1,
            rgba(4),
            0,
        );
        assert_eq!(slots.ingest(2, frame, 5), Ok(IngestOutcome::Queued));
        assert_eq!(slots.classify(1, 5), FrameState::Unavailable);
        assert_eq!(slots.classify(2, 5), FrameState::Current);
        assert_eq!(slots.latest(2).unwrap().identity.source, 20);
    }

    #[test]
    fn states_transition_between_unavailable_simulated_current_and_stale() {
        let mut frames = connected_frames(DEFAULT_UPLOAD_BYTE_BUDGET);
        assert_eq!(
            frames.classify(MonitorTap::Program, 0),
            FrameState::Unavailable
        );

        frames
            .ingest(
                MonitorTap::Program,
                picture(7, input(1), 1, MonitorFrameOrigin::Simulated, 2, 1),
                10_000,
            )
            .unwrap();
        assert_eq!(
            frames.classify(MonitorTap::Program, 10_000),
            FrameState::Simulated
        );
        assert_eq!(
            frames.classify(MonitorTap::Program, 10_999),
            FrameState::Simulated
        );
        assert_eq!(
            frames.classify(MonitorTap::Program, 11_000),
            FrameState::Stale
        );
        let stale = frames.status(MonitorTap::Program, 11_000);
        assert_eq!(stale.state, FrameState::Stale);
        assert_eq!(stale.origin, Some(MonitorFrameOrigin::Simulated));
        assert!(stale.is_simulated());
        assert_eq!(stale.sequence, Some(1));
        assert_eq!(stale.age_ms, Some(1_000));
        assert!(stale.complete);
        assert!(!stale.state.is_live());
        assert!(stale.state.is_stale());
        assert!(stale.state.has_picture());

        // A new native frame is current again and resets its own age.
        frames
            .ingest(
                MonitorTap::Program,
                picture(7, input(1), 2, MonitorFrameOrigin::Native, 2, 1),
                12_000,
            )
            .unwrap();
        assert_eq!(
            frames.classify(MonitorTap::Program, 12_000),
            FrameState::Current
        );
        assert_eq!(
            frames.classify(MonitorTap::Program, 12_999),
            FrameState::Current
        );
        assert_eq!(
            frames.classify(MonitorTap::Program, 13_000),
            FrameState::Stale
        );

        // A new simulated frame is distinct from native current.
        frames
            .ingest(
                MonitorTap::Program,
                picture(7, input(1), 3, MonitorFrameOrigin::Simulated, 2, 1),
                13_000,
            )
            .unwrap();
        assert_eq!(
            frames.classify(MonitorTap::Program, 13_000),
            FrameState::Simulated
        );
    }

    #[test]
    fn incomplete_and_malformed_frames_are_unavailable_and_not_queued() {
        let mut frames = connected_frames(64);
        frames
            .ingest(
                MonitorTap::Program,
                picture(7, input(1), 1, MonitorFrameOrigin::Native, 2, 1),
                100,
            )
            .unwrap();
        assert!(frames.pending_upload(MonitorTap::Program).is_some());
        assert_eq!(frames.pending_upload_bytes(), 8);

        // A malformed pixel buffer is incomplete even if the caller set the
        // completeness flag.
        let malformed = FramePicture::new(
            FrameIdentity {
                epoch: 7,
                source: input(1),
                sequence: 2,
            },
            MonitorFrameOrigin::Native,
            2,
            1,
            rgba(3),
            20,
        )
        .with_complete(true);
        assert!(!malformed.pixels_complete());
        assert_eq!(
            frames.ingest(MonitorTap::Program, malformed, 200),
            Ok(IngestOutcome::Incomplete)
        );
        assert_eq!(
            frames.classify(MonitorTap::Program, 200),
            FrameState::Unavailable
        );
        let latest = frames.latest(MonitorTap::Program).unwrap();
        assert_eq!(latest.identity.sequence, 2);
        assert!(!latest.complete);
        assert!(frames.pending_upload(MonitorTap::Program).is_none());
        assert_eq!(frames.pending_upload_bytes(), 0);

        // An explicit incomplete picture also displaces the old upload.
        let incomplete =
            picture(7, input(1), 3, MonitorFrameOrigin::Simulated, 2, 1).with_complete(false);
        assert_eq!(
            frames.ingest(MonitorTap::Program, incomplete, 300),
            Ok(IngestOutcome::Incomplete)
        );
        assert_eq!(
            frames.classify(MonitorTap::Program, 300),
            FrameState::Unavailable
        );
        assert_eq!(frames.pending_upload_count(), 0);

        frames
            .ingest(
                MonitorTap::Program,
                picture(7, input(1), 4, MonitorFrameOrigin::Native, 2, 1),
                400,
            )
            .unwrap();
        assert_eq!(
            frames.classify(MonitorTap::Program, 400),
            FrameState::Current
        );
        assert_eq!(frames.pending_upload_bytes(), 8);
    }

    #[test]
    fn stale_and_duplicate_sequences_are_rejected_without_replacing_latest() {
        let mut frames = connected_frames(64);
        frames
            .ingest(
                MonitorTap::Program,
                picture(7, input(1), 5, MonitorFrameOrigin::Native, 2, 1),
                100,
            )
            .unwrap();
        let before = frames.latest(MonitorTap::Program).unwrap().clone();

        assert_eq!(
            frames.ingest(
                MonitorTap::Program,
                picture(7, input(1), 4, MonitorFrameOrigin::Native, 2, 2),
                110,
            ),
            Err(FrameRejection::StaleSequence {
                sequence: 4,
                latest: 5
            })
        );
        assert_eq!(
            frames.ingest(
                MonitorTap::Program,
                picture(7, input(1), 5, MonitorFrameOrigin::Native, 2, 2),
                110,
            ),
            Err(FrameRejection::DuplicateSequence { sequence: 5 })
        );
        assert_eq!(frames.latest(MonitorTap::Program), Some(&before));
        assert_eq!(
            frames
                .pending_upload(MonitorTap::Program)
                .unwrap()
                .identity
                .sequence,
            5
        );
        assert_eq!(frames.pending_upload_bytes(), 8);

        // The next newer sequence replaces the stored frame and its upload.
        frames
            .ingest(
                MonitorTap::Program,
                picture(7, input(1), 6, MonitorFrameOrigin::Native, 2, 2),
                120,
            )
            .unwrap();
        let latest = frames.latest(MonitorTap::Program).unwrap();
        assert_eq!(latest.identity.sequence, 6);
        assert_eq!(latest.received_at_ms, 120);
        let pending = frames
            .take_upload(MonitorTap::Program)
            .expect("newest frame queued");
        assert_eq!(pending.identity.sequence, 6);
        assert_eq!(frames.pending_upload_bytes(), 0);
        assert_eq!(
            frames.ingest(
                MonitorTap::Program,
                picture(7, input(1), 6, MonitorFrameOrigin::Native, 2, 1),
                130,
            ),
            Err(FrameRejection::DuplicateSequence { sequence: 6 })
        );
    }

    #[test]
    fn newest_wins_replacement_keeps_one_upload_and_replaces_its_bytes() {
        let mut frames = connected_frames(32);
        frames
            .ingest(
                MonitorTap::Program,
                picture(7, input(1), 1, MonitorFrameOrigin::Native, 1, 1),
                100,
            )
            .unwrap();
        assert_eq!(frames.pending_upload_bytes(), 4);
        assert_eq!(frames.pending_upload_count(), 1);

        // Replacing the slot's pending upload accounts only for the new frame.
        frames
            .ingest(
                MonitorTap::Program,
                picture(7, input(1), 2, MonitorFrameOrigin::Native, 2, 1),
                110,
            )
            .unwrap();
        assert_eq!(frames.pending_upload_bytes(), 8);
        assert_eq!(frames.pending_upload_count(), 1);
        assert_eq!(
            frames
                .pending_upload(MonitorTap::Program)
                .unwrap()
                .identity
                .sequence,
            2
        );

        // A larger complete frame fits because the replaced frame is discounted.
        frames
            .ingest(
                MonitorTap::Program,
                picture(7, input(1), 3, MonitorFrameOrigin::Native, 2, 2),
                120,
            )
            .unwrap();
        assert_eq!(frames.pending_upload_bytes(), 16);
        assert_eq!(
            frames
                .pending_upload(MonitorTap::Program)
                .unwrap()
                .identity
                .sequence,
            3
        );
        assert_eq!(frames.pending_upload_count(), 1);
        assert_eq!(
            frames
                .take_upload(MonitorTap::Program)
                .unwrap()
                .identity
                .sequence,
            3
        );
        assert_eq!(
            frames
                .latest(MonitorTap::Program)
                .unwrap()
                .identity
                .sequence,
            3
        );
    }

    #[test]
    fn bounded_upload_buffers_reject_overflow_and_release_on_take() {
        let mut frames = connected_frames(16);
        frames
            .ingest(
                MonitorTap::Program,
                picture(7, input(1), 1, MonitorFrameOrigin::Simulated, 2, 1),
                100,
            )
            .unwrap();
        frames
            .ingest(
                MonitorTap::Preview,
                picture(7, input(2), 1, MonitorFrameOrigin::Simulated, 2, 1),
                100,
            )
            .unwrap();
        assert_eq!(frames.pending_upload_bytes(), 16);
        assert_eq!(frames.pending_upload_count(), 2);
        let program_latest = frames.latest(MonitorTap::Program).unwrap().clone();
        let program_pending = frames.pending_upload(MonitorTap::Program).unwrap().clone();

        // A larger replacement would need 24 bytes and is rejected atomically.
        assert_eq!(
            frames.ingest(
                MonitorTap::Program,
                picture(7, input(1), 2, MonitorFrameOrigin::Simulated, 2, 2),
                110,
            ),
            Err(FrameRejection::UploadBudgetExceeded {
                frame_bytes: 16,
                used_bytes: 16,
                budget: 16,
            })
        );
        assert_eq!(frames.latest(MonitorTap::Program), Some(&program_latest));
        assert_eq!(
            frames.pending_upload(MonitorTap::Program),
            Some(&program_pending)
        );
        assert_eq!(frames.pending_upload_bytes(), 16);
        assert!(frames.pending_upload_bytes() <= frames.upload_byte_budget());

        // Taking one upload releases its bytes for the newer replacement.
        assert_eq!(
            frames
                .take_upload(MonitorTap::Preview)
                .unwrap()
                .identity
                .sequence,
            1
        );
        assert_eq!(frames.pending_upload_bytes(), 8);
        frames
            .ingest(
                MonitorTap::Program,
                picture(7, input(1), 2, MonitorFrameOrigin::Simulated, 2, 2),
                120,
            )
            .unwrap();
        assert_eq!(frames.pending_upload_bytes(), 16);
        assert_eq!(
            frames
                .latest(MonitorTap::Program)
                .unwrap()
                .identity
                .sequence,
            2
        );
        assert!(frames.pending_upload_bytes() <= frames.upload_byte_budget());

        // A single frame larger than the whole budget is rejected before state
        // changes.
        let mut tiny = connected_frames(8);
        assert_eq!(
            tiny.ingest(
                MonitorTap::Program,
                picture(7, input(1), 1, MonitorFrameOrigin::Native, 2, 2),
                10,
            ),
            Err(FrameRejection::UploadBudgetExceeded {
                frame_bytes: 16,
                used_bytes: 0,
                budget: 8,
            })
        );
        assert_eq!(
            tiny.classify(MonitorTap::Program, 10),
            FrameState::Unavailable
        );
        assert_eq!(tiny.pending_upload_bytes(), 0);
        let pending = tiny.pending_uploads().collect::<Vec<_>>();
        assert!(pending.is_empty());
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one connect/disconnect/epoch transition walk
    fn disconnect_and_epoch_changes_invalidate_frames_and_uploads() {
        let mut frames = MonitorFrames::default();
        assert_eq!(
            frames.classify(MonitorTap::Program, 0),
            FrameState::Disconnected
        );
        assert_eq!(
            frames.ingest(
                MonitorTap::Program,
                picture(1, input(1), 1, MonitorFrameOrigin::Native, 2, 1),
                0,
            ),
            Err(FrameRejection::Disconnected)
        );

        frames.connect(1);
        assert!(frames.is_connected());
        assert_eq!(frames.epoch(), Some(1));
        assert!(frames.set_source(MonitorTap::Program, input(1)));
        frames
            .ingest(
                MonitorTap::Program,
                picture(1, input(1), 5, MonitorFrameOrigin::Simulated, 2, 1),
                100,
            )
            .unwrap();
        assert_eq!(
            frames.classify(MonitorTap::Program, 100),
            FrameState::Simulated
        );
        assert_eq!(frames.pending_upload_bytes(), 8);

        // Connecting to the same epoch is idempotent.
        frames.connect(1);
        assert_eq!(
            frames.classify(MonitorTap::Program, 100),
            FrameState::Simulated
        );
        assert!(frames.pending_upload(MonitorTap::Program).is_some());

        // A new epoch cannot upload or accept the old epoch's frames.
        frames.connect(2);
        assert_eq!(frames.epoch(), Some(2));
        assert_eq!(
            frames.classify(MonitorTap::Program, 100),
            FrameState::Unavailable
        );
        assert_eq!(frames.pending_upload_count(), 0);
        assert_eq!(frames.pending_upload_bytes(), 0);
        assert!(frames.latest(MonitorTap::Program).is_none());
        assert!(frames.take_upload(MonitorTap::Program).is_none());
        assert_eq!(
            frames.ingest(
                MonitorTap::Program,
                picture(1, input(1), 6, MonitorFrameOrigin::Simulated, 2, 1),
                110,
            ),
            Err(FrameRejection::EpochMismatch {
                expected: 2,
                actual: 1
            })
        );

        // Sequences may restart after reconnect in the new epoch.
        assert!(frames.set_source(MonitorTap::Program, input(1)));
        frames
            .ingest(
                MonitorTap::Program,
                picture(2, input(1), 1, MonitorFrameOrigin::Simulated, 2, 1),
                120,
            )
            .unwrap();
        assert_eq!(
            frames
                .pending_upload(MonitorTap::Program)
                .unwrap()
                .identity
                .epoch,
            2
        );

        // Disconnecting clears the picture and pending upload.
        frames.disconnect();
        assert_eq!(
            frames.classify(MonitorTap::Program, 120),
            FrameState::Disconnected
        );
        assert_eq!(frames.epoch(), None);
        assert_eq!(
            frames
                .take_upload(MonitorTap::Program)
                .map(|f| f.identity.epoch),
            None
        );
        assert_eq!(frames.pending_upload_bytes(), 0);
        assert_eq!(
            frames.ingest(
                MonitorTap::Program,
                picture(2, input(1), 2, MonitorFrameOrigin::Simulated, 2, 1),
                130,
            ),
            Err(FrameRejection::Disconnected)
        );
    }

    #[test]
    fn source_change_invalidates_pending_upload_and_marks_old_picture_stale() {
        let mut frames = connected_frames(64);
        assert_eq!(
            frames.ingest(
                MonitorTap::Program,
                picture(7, input(1), 1, MonitorFrameOrigin::Simulated, 2, 1),
                100,
            ),
            Ok(IngestOutcome::Queued)
        );
        assert_eq!(
            frames.classify(MonitorTap::Program, 100),
            FrameState::Simulated
        );
        assert!(frames.pending_upload(MonitorTap::Program).is_some());
        assert_eq!(frames.pending_upload_bytes(), 8);

        // Repeating the same source keeps the pending upload.
        assert!(!frames.set_source(MonitorTap::Program, input(1)));
        assert!(frames.pending_upload(MonitorTap::Program).is_some());

        // Switching source drops the queued old-source picture; the stored
        // old picture becomes stale rather than current.
        assert!(frames.set_source(MonitorTap::Program, input(3)));
        assert!(frames.pending_upload(MonitorTap::Program).is_none());
        assert_eq!(frames.pending_upload_bytes(), 0);
        assert_eq!(frames.classify(MonitorTap::Program, 100), FrameState::Stale);
        let stale_status = frames.status(MonitorTap::Program, 100);
        assert_eq!(stale_status.state, FrameState::Stale);
        assert!(stale_status.is_simulated());
        assert_eq!(
            frames.latest(MonitorTap::Program).unwrap().identity.source,
            input(1)
        );

        // Late frames from the old source are rejected at any sequence.
        assert_eq!(
            frames.ingest(
                MonitorTap::Program,
                picture(7, input(1), 9, MonitorFrameOrigin::Simulated, 2, 1),
                110,
            ),
            Err(FrameRejection::SourceMismatch)
        );
        assert!(frames.pending_upload(MonitorTap::Program).is_none());

        // The new source's newer frame replaces the stale picture and queues.
        assert_eq!(
            frames.ingest(
                MonitorTap::Program,
                picture(7, input(3), 2, MonitorFrameOrigin::Simulated, 2, 1),
                120,
            ),
            Ok(IngestOutcome::Queued)
        );
        assert_eq!(
            frames.classify(MonitorTap::Program, 120),
            FrameState::Simulated
        );
        assert_eq!(
            frames
                .take_upload(MonitorTap::Program)
                .unwrap()
                .identity
                .source,
            input(3)
        );
        assert_eq!(
            frames.ingest(
                MonitorTap::Program,
                picture(7, input(1), 10, MonitorFrameOrigin::Simulated, 2, 1),
                130,
            ),
            Err(FrameRejection::SourceMismatch)
        );
    }

    #[test]
    fn monitor_image_helper_maps_fields_and_rejects_malformed_pixels() {
        let mut frames = connected_frames(64);
        let first = monitor_image(MonitorTap::Program, 7, 8);
        let first_rgba = Arc::clone(&first.rgba);
        let outcome = frames.ingest_monitor_image(7, first, 50).unwrap();
        assert_eq!(outcome, IngestOutcome::Queued);
        let latest = frames.latest(MonitorTap::Program).unwrap();
        assert_eq!(
            latest.identity,
            FrameIdentity {
                epoch: 7,
                source: input(1),
                sequence: 7,
            }
        );
        assert_eq!(latest.origin, MonitorFrameOrigin::Simulated);
        assert_eq!((latest.width, latest.height), (2, 1));
        assert_eq!(latest.engine_frame, 99);
        assert!(latest.complete);
        assert!(Arc::ptr_eq(&latest.rgba, &first_rgba));
        assert_eq!(
            frames.classify(MonitorTap::Program, 50),
            FrameState::Simulated
        );
        assert!(
            frames
                .pending_upload(MonitorTap::Program)
                .unwrap()
                .shares_pixels(latest)
        );
        let upload = frames.take_upload(MonitorTap::Program).unwrap();
        assert_eq!(upload.identity.sequence, 7);

        // A malformed buffer is stored as incomplete/unavailable and does not
        // queue an upload.
        let malformed = monitor_image(MonitorTap::Program, 8, 3);
        assert_eq!(
            frames.ingest_monitor_image(7, malformed, 60),
            Ok(IngestOutcome::Incomplete)
        );
        assert_eq!(
            frames.classify(MonitorTap::Program, 60),
            FrameState::Unavailable
        );
        assert!(frames.pending_upload(MonitorTap::Program).is_none());
        assert_eq!(frames.pending_upload_bytes(), 0);

        // A stale epoch from another connection is rejected.
        assert_eq!(
            frames.ingest_monitor_image(6, monitor_image(MonitorTap::Program, 9, 8), 70),
            Err(FrameRejection::EpochMismatch {
                expected: 7,
                actual: 6
            })
        );
    }

    #[test]
    fn status_reports_absent_stale_and_recovered_metadata() {
        let mut frames = connected_frames(64);
        let absent = frames.status(MonitorTap::Preview, 0);
        assert_eq!(absent.state, FrameState::Unavailable);
        assert_eq!(absent.origin, None);
        assert_eq!(absent.sequence, None);
        assert_eq!(absent.age_ms, None);
        assert!(!absent.complete);
        assert!(!absent.is_simulated());

        frames
            .ingest(
                MonitorTap::Preview,
                picture(7, input(2), 4, MonitorFrameOrigin::Native, 2, 1),
                500,
            )
            .unwrap();
        let current = frames.status(MonitorTap::Preview, 500);
        assert_eq!(current.state, FrameState::Current);
        assert_eq!(current.origin, Some(MonitorFrameOrigin::Native));
        assert_eq!(current.sequence, Some(4));
        assert_eq!(current.age_ms, Some(0));
        assert!(current.complete);
        assert!(!current.is_simulated());
        assert!(current.state.is_live());
        assert!(current.state.has_picture());

        // Time moving backwards saturates the age at zero.
        assert_eq!(frames.age_ms(MonitorTap::Preview, 400), Some(0));
        assert_eq!(
            frames.classify(MonitorTap::Preview, 400),
            FrameState::Current
        );
        assert_eq!(
            frames.status(MonitorTap::Preview, 1_500).state,
            FrameState::Stale
        );
        assert_eq!(
            frames.status(MonitorTap::Preview, 1_500).age_ms,
            Some(1_000)
        );

        frames
            .ingest(
                MonitorTap::Preview,
                picture(7, input(2), 5, MonitorFrameOrigin::Native, 2, 1),
                1_600,
            )
            .unwrap();
        assert_eq!(
            frames.classify(MonitorTap::Preview, 1_600),
            FrameState::Current
        );

        assert!(frames.remove_slot(MonitorTap::Preview));
        assert!(!frames.remove_slot(MonitorTap::Preview));
        assert_eq!(
            frames.classify(MonitorTap::Preview, 1_600),
            FrameState::Unavailable
        );
        assert_eq!(frames.expected_source(MonitorTap::Preview), None);
        assert!(frames.latest(MonitorTap::Preview).is_none());
    }
}
