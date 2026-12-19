//! Toolkit-free live input add/remove catalogue state and presentation.
//!
//! Pure helpers pick the new input's identifier and suggested name, gate
//! add/remove actions with an operator reason, word refusals, parse or
//! format alias effect tokens, keep the Add input dialog draft and summary,
//! and track sent requests to success, refusal or timeout. Drawing stays in
//! the shell.

use fm_protocol::{LiveInputSource, RefusalReason, WireLayerEffect};
use fm_types::{FrameRate, InputId, MAX_INPUT_NAME_BYTES};

use crate::capture_input_workflow::CaptureDraft;
use crate::i18n::{Arg, Locale, Msg};
use crate::input_workflow::{
    InputGate, InputIntent, InputRefusal, InputUsage, InputWorkflowState, MAX_LIVE_INPUTS,
    input_usage,
};
use crate::media_list_workflow::MediaListDraft;
use crate::monitor_presentation::fallback_input_name;
use crate::network_stream_workflow::{FieldProblem, NetworkStreamDraft};
use crate::screen_capture_workflow::ScreenCaptureDraft;
use crate::still_input_workflow::{ImageDraft, SlideshowDraft};
use crate::switching::{ControlGate, ControlPermission};
use crate::system_audio_workflow::SystemAudioDraft;
use crate::toast_queue::ToastKind;
use crate::{ClientView, Refusal};

/// The project padlock blocks a live input add/remove.
pub const PROJECT_LOCKED_REASON: &str = InputRefusal::ProjectLocked.english();
/// The input's own padlock blocks removing it.
pub const INPUT_LOCKED_REASON: &str = InputRefusal::InputLocked.english();
/// The show is at the live input limit.
pub const INPUT_LIMIT_REASON: &str = InputRefusal::InputLimit.english();
/// The input does not exist in the replicated view.
pub const UNKNOWN_INPUT_REASON: &str = Msg::ReasonUnknownInput.en();
/// A removal of this input is already pending.
pub const REMOVAL_PENDING_REASON: &str = InputRefusal::RemovalPending.english();
/// The input is on Program.
pub const ON_PROGRAM_REASON: &str = InputRefusal::InUse(InputUsage::OnProgram).english();
/// The input is on Preview.
pub const ON_PREVIEW_REASON: &str = InputRefusal::InUse(InputUsage::OnPreview).english();
/// The input is an endpoint of a transition.
pub const IN_TRANSITION_REASON: &str = InputRefusal::InUse(InputUsage::InTransition).english();
/// The input is a Stinger slot's media source.
pub const STINGER_MEDIA_REASON: &str = InputRefusal::InUse(InputUsage::StingerMedia).english();
/// The input is an overlay source on air.
pub const OVERLAY_ON_AIR_REASON: &str = InputRefusal::InUse(InputUsage::OverlayOnAir).english();
/// The input is in an overlay's queued sources.
pub const OVERLAY_QUEUED_REASON: &str = InputRefusal::InUse(InputUsage::OverlayQueued).english();

/// An outcome is assumed lost when a request was never seen pending after
/// this long (for example the queue was full or the payload was refused
/// locally before sending).
pub const CATALOGUE_TIMEOUT_MS: u32 = 15_000;

/// One live input add or remove the client has sent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CatalogueRequest {
    Add { input: InputId, name: String },
    Remove { input: InputId },
}

impl CatalogueRequest {
    /// The input the request adds or removes.
    #[must_use]
    pub const fn input(&self) -> InputId {
        match self {
            Self::Add { input, .. } | Self::Remove { input } => *input,
        }
    }

    /// Whether the request adds an input (else removes one).
    #[must_use]
    pub const fn is_add(&self) -> bool {
        matches!(self, Self::Add { .. })
    }
}

/// A refused live input add or remove with its stable reason.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogueRefusal {
    /// The refused command's identifier; each refusal is announced once.
    pub command_id: String,
    pub request: CatalogueRequest,
    /// Top-level rejection code (`conflict`, `invalid_command`, ...).
    pub code: String,
    /// Stable reason code from the first field issue, when present
    /// (`input_in_use`, `duplicate_name`, `project_locked`, ...).
    pub reason: Option<String>,
    /// The field issue's message, else the rejection message.
    pub message: String,
    /// The typed refusal reason (Protocol 2.45), worded in the console
    /// language; `None` falls back to `reason` and `message`.
    pub typed_reason: Option<RefusalReason>,
}

/// One frame's replicated catalogue state as the tracker observes it.
#[derive(Clone, Copy, Debug)]
pub struct CatalogueObservation<'a> {
    pub view: Option<&'a ClientView>,
    pub pending: &'a [CatalogueRequest],
    pub refusal: Option<&'a CatalogueRefusal>,
    pub error: Option<&'a str>,
    pub ready: bool,
}

/// One sent add or remove awaiting its outcome.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Outstanding {
    request: CatalogueRequest,
    /// Display name: the new name, or the removed input's name at send time.
    name: String,
    key: String,
    age_ms: u32,
    /// The request was seen among the client's pending commands.
    seen_pending: bool,
}

/// A toast the tracker raises or replaces, keyed per request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogueToast {
    pub key: String,
    pub kind: ToastKind,
    pub message: String,
    /// Hover detail: a refusal's stable reason code.
    pub detail: Option<String>,
}

/// What one frame of tracking resolved.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatalogueOutcomes {
    pub toasts: Vec<CatalogueToast>,
    /// A refusal was announced here, so the generic error toast for the same
    /// rejection is redundant.
    pub refusal_announced: bool,
}

/// Tracks sent adds and removes from pending to success or refusal.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatalogueTracker {
    outstanding: Vec<Outstanding>,
    seen_refusal: Option<String>,
    next_key: u64,
    /// Language of the pending and outcome toasts this tracker words.
    pub locale: Locale,
}

impl CatalogueTracker {
    /// Records a sent request and returns its pending toast.
    pub fn submit(&mut self, request: CatalogueRequest, name: String) -> CatalogueToast {
        let key = format!("input-catalogue-{}", self.next_key);
        self.next_key = self.next_key.wrapping_add(1);
        let l = self.locale;
        let message = match &request {
            CatalogueRequest::Add { input, .. } => l.format(
                Msg::ToastAdding,
                &[
                    ("name", Arg::Str(&name)),
                    ("input", Arg::Str(&input.to_string())),
                ],
            ),
            CatalogueRequest::Remove { input } => l.format(
                Msg::ToastRemoving,
                &[
                    ("name", Arg::Str(&name)),
                    ("input", Arg::Str(&input.to_string())),
                ],
            ),
        };
        self.outstanding.push(Outstanding {
            request,
            name,
            key: key.clone(),
            age_ms: 0,
            seen_pending: false,
        });
        CatalogueToast {
            key,
            kind: ToastKind::Pending,
            message,
            detail: None,
        }
    }

    /// Resolves requests against this frame's state: the replicated catalogue
    /// shows success, a matching refusal or a request that left the pending
    /// set without effect shows a refusal, and a request never seen pending
    /// times out.
    pub fn observe(
        &mut self,
        observation: CatalogueObservation<'_>,
        dt_ms: u32,
    ) -> CatalogueOutcomes {
        let mut outcomes = CatalogueOutcomes::default();
        let fresh_refusal = observation
            .refusal
            .filter(|refusal| self.seen_refusal.as_deref() != Some(refusal.command_id.as_str()));
        if let Some(refusal) = fresh_refusal {
            self.seen_refusal = Some(refusal.command_id.clone());
        }
        let ready = observation.ready;
        let locale = self.locale;
        self.outstanding.retain_mut(|outstanding| {
            outstanding.age_ms = outstanding.age_ms.saturating_add(dt_ms);
            let pending = observation.pending.contains(&outstanding.request);
            outstanding.seen_pending |= pending;
            let resolved = resolve(
                locale,
                outstanding,
                observation.view,
                observation.error,
                pending,
                ready,
                fresh_refusal,
            );
            if let Some((kind, message)) = resolved {
                let refused = fresh_refusal
                    .filter(|refusal| refusal.request == outstanding.request)
                    .filter(|_| kind == ToastKind::Error);
                if refused.is_some() {
                    outcomes.refusal_announced = true;
                }
                outcomes.toasts.push(CatalogueToast {
                    key: outstanding.key.clone(),
                    kind,
                    message,
                    detail: refused.map(|refusal| {
                        crate::i18n::refusal_code_detail(locale, catalogue_refusal_code(refusal))
                    }),
                });
                return false;
            }
            true
        });
        // A refusal of a request this console did not track (sent before a
        // restart, say) is still worded for the operator.
        if let Some(refusal) = fresh_refusal
            && !outcomes.refusal_announced
        {
            let name = match &refusal.request {
                CatalogueRequest::Add { name, .. } => name.clone(),
                CatalogueRequest::Remove { input } => observation
                    .view
                    .and_then(|view| input_name(view, *input))
                    .map_or_else(|| fallback_input_name(locale, *input), str::to_owned),
            };
            outcomes.toasts.push(CatalogueToast {
                key: format!("input-catalogue-refusal-{}", refusal.command_id),
                kind: ToastKind::Error,
                message: catalogue_refusal_message(locale, refusal, &name),
                detail: Some(crate::i18n::refusal_code_detail(
                    locale,
                    catalogue_refusal_code(refusal),
                )),
            });
            outcomes.refusal_announced = true;
        }
        outcomes
    }

    /// The toolkit-free pending-input state: adds and removals still in
    /// flight, from this console and the client's pending catalogue.
    #[must_use]
    pub fn workflow_state(&self, pending: &[CatalogueRequest]) -> InputWorkflowState {
        let pending_adds = self
            .add_requests(pending)
            .map(|(input, name)| (input, name.to_owned()))
            .collect();
        let pending_removals = self
            .outstanding
            .iter()
            .map(|outstanding| &outstanding.request)
            .chain(pending)
            .filter_map(|request| match request {
                CatalogueRequest::Remove { input } => Some(*input),
                CatalogueRequest::Add { .. } => None,
            })
            .collect();
        InputWorkflowState {
            pending_adds,
            pending_removals,
            alias_inputs: None,
        }
    }

    /// Adds still in flight, by this console or seen pending in the client.
    #[must_use]
    pub fn adds_in_flight(&self, pending: &[CatalogueRequest]) -> usize {
        self.workflow_state(pending).adds_in_flight()
    }

    /// Whether a removal of `input` is in flight.
    #[must_use]
    pub fn removal_in_flight(&self, pending: &[CatalogueRequest], input: InputId) -> bool {
        self.workflow_state(pending).is_removal_pending(input)
    }

    /// Names in use by inputs and by adds in flight.
    #[must_use]
    pub fn taken_names<'a>(
        &'a self,
        view: Option<&'a ClientView>,
        pending: &'a [CatalogueRequest],
    ) -> Vec<&'a str> {
        let mut names: Vec<&str> = view
            .map(|view| view.input_names.iter().map(String::as_str).collect())
            .unwrap_or_default();
        names.extend(self.add_requests(pending).map(|(_, name)| name));
        names
    }

    /// Identifiers in use by inputs and by adds in flight.
    #[must_use]
    pub fn taken_ids(&self, view: &ClientView, pending: &[CatalogueRequest]) -> Vec<InputId> {
        self.workflow_state(pending).taken_ids(view)
    }

    /// Display name of the first add in flight, for the bank's add tile.
    #[must_use]
    pub fn first_add_name(&self) -> Option<&str> {
        self.outstanding
            .iter()
            .find(|outstanding| outstanding.request.is_add())
            .map(|outstanding| outstanding.name.as_str())
    }

    fn add_requests<'a>(
        &'a self,
        pending: &'a [CatalogueRequest],
    ) -> impl Iterator<Item = (InputId, &'a str)> + 'a {
        let mut seen: Vec<InputId> = Vec::new();
        self.outstanding
            .iter()
            .map(|outstanding| &outstanding.request)
            .chain(pending)
            .filter_map(move |request| match request {
                CatalogueRequest::Add { input, name } if !seen.contains(input) => {
                    seen.push(*input);
                    Some((*input, name.as_str()))
                }
                _ => None,
            })
    }
}

fn input_name(view: &ClientView, input: InputId) -> Option<&str> {
    view.inputs
        .iter()
        .position(|candidate| *candidate == input)
        .map(|index| view.input_names[index].as_str())
}

/// The toast that resolves one request this frame, if it resolves.
fn resolve(
    l: Locale,
    outstanding: &Outstanding,
    view: Option<&ClientView>,
    error: Option<&str>,
    pending: bool,
    ready: bool,
    fresh_refusal: Option<&CatalogueRefusal>,
) -> Option<(ToastKind, String)> {
    let name = outstanding.name.as_str();
    let add = outstanding.request.is_add();
    if let Some(view) = view.filter(|_| ready) {
        match &outstanding.request {
            CatalogueRequest::Add { input, .. } => {
                if let Some(index) = view.inputs.iter().position(|candidate| candidate == input) {
                    return Some((
                        ToastKind::Success,
                        l.format(
                            Msg::ToastAdded,
                            &[
                                ("name", Arg::Str(&view.input_names[index])),
                                ("input", Arg::Str(&input.to_string())),
                                ("position", Arg::from(index + 1)),
                            ],
                        ),
                    ));
                }
            }
            CatalogueRequest::Remove { input } => {
                if !pending && !view.inputs.contains(input) {
                    return Some((
                        ToastKind::Success,
                        l.format(
                            Msg::ToastRemoved,
                            &[
                                ("name", Arg::Str(name)),
                                ("input", Arg::Str(&input.to_string())),
                            ],
                        ),
                    ));
                }
            }
        }
    }
    if let Some(refusal) = fresh_refusal.filter(|refusal| refusal.request == outstanding.request) {
        return Some((
            ToastKind::Error,
            catalogue_refusal_message(l, refusal, name),
        ));
    }
    if !ready || pending {
        return None;
    }
    let detail = error.unwrap_or_else(|| l.text(Msg::NoDaemonResult));
    let args = [("name", Arg::Str(name)), ("detail", Arg::Str(detail))];
    if outstanding.seen_pending {
        return Some((
            ToastKind::Error,
            l.format(
                if add {
                    Msg::ToastAddNotApplied
                } else {
                    Msg::ToastRemovalNotApplied
                },
                &args,
            ),
        ));
    }
    (outstanding.age_ms >= CATALOGUE_TIMEOUT_MS).then(|| {
        (
            ToastKind::Error,
            l.format(
                if add {
                    Msg::ToastAddNotConfirmed
                } else {
                    Msg::ToastRemovalNotConfirmed
                },
                &[
                    args[0],
                    args[1],
                    ("seconds", Arg::from(CATALOGUE_TIMEOUT_MS / 1_000)),
                ],
            ),
        )
    })
}

/// The generator a new input is added with.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NewInputKind {
    Solid,
    Bars,
    /// A network stream input (IN-015).
    Network,
    /// A local camera or capture card input (IN-001).
    Capture,
    /// An audio-only input that hears the server's system audio (AU-011).
    SystemAudio,
    /// One still picture (IN-008).
    Image,
    /// Pictures shown one after another (IN-009).
    Slideshow,
    /// A media list input: files played one after another (IN-006).
    MediaList,
    /// A screen or application window of the server's desktop (IN-011).
    ScreenCapture,
    /// A Replay input: cues and plays captured replay events (OR-012).
    Replay,
    /// A virtual input rendering another input (IN-024).
    Alias,
    /// A Program or Preview feed input (IN-025).
    MixFeed,
}

impl NewInputKind {
    /// Base of the suggested name (`Solid Colour 1`, `Colour Bars 1`).
    #[must_use]
    pub const fn base_name(self) -> &'static str {
        self.base_name_key().en()
    }

    /// The message key of the base name.
    #[must_use]
    pub const fn base_name_key(self) -> Msg {
        match self {
            Self::Solid => Msg::NameSolidColour,
            Self::Bars => Msg::NameColourBars,
            Self::Network => Msg::NameNetworkStream,
            Self::Capture => Msg::NameCapture,
            Self::SystemAudio => Msg::NameSystemAudio,
            Self::Image => Msg::NameImage,
            Self::Slideshow => Msg::NameSlideshow,
            Self::MediaList => Msg::NameMediaList,
            Self::ScreenCapture => Msg::NameScreenCapture,
            Self::Replay => Msg::NameReplay,
            Self::Alias => Msg::NameAlias,
            Self::MixFeed => Msg::NameMixFeed,
        }
    }

    /// The kind's short picker key label.
    #[must_use]
    pub const fn key_label(self) -> Msg {
        match self {
            Self::Solid => Msg::KindSolidKey,
            Self::Bars => Msg::KindBarsKey,
            Self::Network => Msg::KindNetworkKey,
            Self::Capture => Msg::KindCaptureKey,
            Self::SystemAudio => Msg::KindSystemAudioKey,
            Self::Image => Msg::KindImageKey,
            Self::Slideshow => Msg::KindSlideshowKey,
            Self::MediaList => Msg::KindMediaListKey,
            Self::ScreenCapture => Msg::KindScreenCaptureKey,
            Self::Replay => Msg::KindReplayKey,
            Self::Alias => Msg::KindAliasKey,
            Self::MixFeed => Msg::KindMixFeedKey,
        }
    }

    /// The kind's picker hover description.
    #[must_use]
    pub const fn description(self) -> Msg {
        match self {
            Self::Solid => Msg::KindSolidHover,
            Self::Bars => Msg::KindBarsHover,
            Self::Network => Msg::KindNetworkHover,
            Self::Capture => Msg::KindCaptureHover,
            Self::SystemAudio => Msg::KindSystemAudioHover,
            Self::Image => Msg::KindImageHover,
            Self::Slideshow => Msg::KindSlideshowHover,
            Self::MediaList => Msg::KindMediaListHover,
            Self::ScreenCapture => Msg::KindScreenCaptureHover,
            Self::Replay => Msg::KindReplayHover,
            Self::Alias => Msg::KindAliasHover,
            Self::MixFeed => Msg::KindMixFeedHover,
        }
    }
}

/// An opaque sRGB colour chosen for a solid-colour input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InputColour {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

impl InputColour {
    /// A colour from its red, green and blue channels.
    #[must_use]
    pub const fn new(red: u8, green: u8, blue: u8) -> Self {
        Self { red, green, blue }
    }
}

/// The colour a fresh solid-colour draft starts on (the blue preset).
pub const DEFAULT_SOLID_COLOUR: InputColour = InputColour::new(20, 60, 140);

/// Add input dialog state.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent form options and focus flags
pub struct AddInputDraft {
    pub kind: NewInputKind,
    pub name: String,
    /// The operator typed a name; kind changes no longer re-suggest one.
    pub name_edited: bool,
    pub color: InputColour,
    /// The stream form of a network stream input (IN-015).
    pub stream: NetworkStreamDraft,
    /// The capture form of a camera or capture card input (IN-001).
    pub capture: CaptureDraft,
    /// The system audio form (AU-011).
    pub system_audio: SystemAudioDraft,
    /// The image form (IN-008).
    pub image: ImageDraft,
    /// The slideshow form (IN-009).
    pub slideshow: SlideshowDraft,
    /// The media list form (IN-006).
    pub media_list: MediaListDraft,
    /// The screen and window capture form (IN-011).
    pub screen_capture: ScreenCaptureDraft,
    /// The input an alias shows (IN-024).
    pub alias_target: Option<InputId>,
    /// Whether the alias crops its target, and the project-pixel crop.
    pub alias_crop: bool,
    pub alias_crop_x: u32,
    pub alias_crop_y: u32,
    pub alias_crop_width: u32,
    pub alias_crop_height: u32,
    /// Space-separated alias effect tokens (IN-024).
    pub alias_effects: String,
    /// Alias-local opacity and optional mask (IN-024).
    pub alias_opacity: u8,
    pub alias_mask: bool,
    pub alias_mask_x: u32,
    pub alias_mask_y: u32,
    pub alias_mask_width: u32,
    pub alias_mask_height: u32,
    pub alias_mask_invert: bool,
    /// Whether a feed shows Program (`true`) or Preview (IN-025).
    pub feed_program: bool,
    /// The name field takes keyboard focus once, when the dialog opens.
    pub focus_pending: bool,
    /// Language of the suggested name.
    pub locale: Locale,
}

impl AddInputDraft {
    /// A fresh dialog draft: the Solid kind, its suggested name, the default
    /// blue, the show's frame rate and random seed for a slideshow, and the
    /// first input preselected as an alias target.
    #[must_use]
    pub fn new(
        locale: Locale,
        rate: FrameRate,
        seed: u64,
        first_input: Option<InputId>,
        taken: &[&str],
    ) -> Self {
        let kind = NewInputKind::Solid;
        Self {
            kind,
            name: localized_input_name(locale, kind, taken),
            name_edited: false,
            color: DEFAULT_SOLID_COLOUR,
            stream: NetworkStreamDraft::default(),
            capture: CaptureDraft::default(),
            system_audio: SystemAudioDraft::default(),
            image: ImageDraft::default(),
            slideshow: SlideshowDraft::new(rate, seed),
            media_list: MediaListDraft::default(),
            screen_capture: ScreenCaptureDraft::default(),
            alias_target: first_input,
            alias_crop: false,
            alias_crop_x: 0,
            alias_crop_y: 0,
            alias_crop_width: 1_920,
            alias_crop_height: 1_080,
            alias_effects: String::new(),
            alias_opacity: u8::MAX,
            alias_mask: false,
            alias_mask_x: 0,
            alias_mask_y: 0,
            alias_mask_width: 1_920,
            alias_mask_height: 1_080,
            alias_mask_invert: false,
            feed_program: true,
            focus_pending: true,
            locale,
        }
    }

    /// Switches the kind, re-suggesting the name unless the operator typed one.
    pub fn set_kind(&mut self, kind: NewInputKind, taken: &[&str]) {
        self.kind = kind;
        if !self.name_edited {
            self.name = localized_input_name(self.locale, kind, taken);
        }
    }

    /// The new input's source, or why the stream or capture form is
    /// unusable.
    ///
    /// # Errors
    ///
    /// Returns the English catalog reason of the first invalid form field.
    pub fn source(&self) -> Result<LiveInputSource, &'static str> {
        Ok(match self.kind {
            NewInputKind::Solid => LiveInputSource::Solid {
                red: self.color.red,
                green: self.color.green,
                blue: self.color.blue,
                alpha: 255,
            },
            NewInputKind::Bars => LiveInputSource::Bars,
            NewInputKind::Network => {
                LiveInputSource::NetworkStream(Box::new(self.stream.config()?))
            }
            NewInputKind::Capture => LiveInputSource::Capture(Box::new(self.capture.config()?)),
            NewInputKind::SystemAudio => {
                LiveInputSource::SystemAudio(Box::new(self.system_audio.config()?))
            }
            NewInputKind::Image => LiveInputSource::Image(Box::new(self.image.config()?)),
            NewInputKind::Slideshow => {
                LiveInputSource::Slideshow(Box::new(self.slideshow.config()?))
            }
            // Created by `media_list create`, never `input_add`.
            NewInputKind::MediaList => return Err(self.media_list.items().err().unwrap_or("")),
            NewInputKind::ScreenCapture => {
                LiveInputSource::ScreenCapture(Box::new(self.screen_capture.config()?))
            }
            NewInputKind::Replay => LiveInputSource::Replay,
            NewInputKind::Alias => {
                let crop = self.alias_crop.then_some(fm_protocol::WireLayerCrop {
                    x: self.alias_crop_x,
                    y: self.alias_crop_y,
                    width: self.alias_crop_width,
                    height: self.alias_crop_height,
                });
                if crop.is_some_and(|crop| !crop.fits_source()) {
                    return Err(Msg::AddInputAliasCropInvalid.en());
                }
                if self.alias_mask && !self.alias_mask_fits() {
                    return Err(Msg::AddInputAliasMaskInvalid.en());
                }
                LiveInputSource::Alias {
                    target: fm_protocol::WireInputId::from_domain(
                        self.alias_target.ok_or(Msg::AddInputAliasRequired.en())?,
                    ),
                    crop,
                    effects: parse_alias_effects(&self.alias_effects).map_err(Msg::en)?,
                    opacity: self.alias_opacity,
                    mask: self.alias_mask.then_some(fm_protocol::WireLayerMask {
                        x: self.alias_mask_x,
                        y: self.alias_mask_y,
                        width: self.alias_mask_width,
                        height: self.alias_mask_height,
                        invert: self.alias_mask_invert,
                    }),
                }
            }
            NewInputKind::MixFeed if self.feed_program => LiveInputSource::ProgramFeed,
            NewInputKind::MixFeed => LiveInputSource::PreviewFeed,
        })
    }

    /// Whether the draft mask is nonempty and inside the alias picture (its
    /// crop when it has one, the source bound otherwise).
    fn alias_mask_fits(&self) -> bool {
        let (width, height) = if self.alias_crop {
            (self.alias_crop_width, self.alias_crop_height)
        } else {
            (
                fm_protocol::MAX_SOURCE_CROP_SIDE,
                fm_protocol::MAX_SOURCE_CROP_SIDE,
            )
        };
        self.alias_mask_width > 0
            && self.alias_mask_height > 0
            && self
                .alias_mask_x
                .checked_add(self.alias_mask_width)
                .is_some_and(|right| right <= width)
            && self
                .alias_mask_y
                .checked_add(self.alias_mask_height)
                .is_some_and(|bottom| bottom <= height)
    }

    /// The stream or capture form field the source fails on: its label,
    /// the reason, and whether it is only still to be filled in.
    #[must_use]
    pub fn source_problem(&self) -> Option<FieldProblem<Msg>> {
        let problem = match self.kind {
            NewInputKind::Solid
            | NewInputKind::Bars
            | NewInputKind::Replay
            | NewInputKind::MixFeed => return None,
            NewInputKind::Alias => {
                if self.alias_target.is_none() {
                    return Some(FieldProblem {
                        field: Msg::AddInputAliasTarget,
                        reason: Msg::AddInputAliasRequired.en(),
                        prompt: true,
                    });
                }
                if self.alias_crop {
                    let crop = fm_protocol::WireLayerCrop {
                        x: self.alias_crop_x,
                        y: self.alias_crop_y,
                        width: self.alias_crop_width,
                        height: self.alias_crop_height,
                    };
                    if !crop.fits_source() {
                        return Some(FieldProblem {
                            field: Msg::AddInputAliasCropWidth,
                            reason: Msg::AddInputAliasCropInvalid.en(),
                            prompt: false,
                        });
                    }
                }
                if parse_alias_effects(&self.alias_effects).is_err() {
                    return Some(FieldProblem {
                        field: Msg::AddInputAliasEffects,
                        reason: Msg::AddInputAliasEffectsInvalid.en(),
                        prompt: false,
                    });
                }
                if self.alias_mask && !self.alias_mask_fits() {
                    return Some(FieldProblem {
                        field: Msg::AddInputAliasMask,
                        reason: Msg::AddInputAliasMaskInvalid.en(),
                        prompt: false,
                    });
                }
                return None;
            }
            NewInputKind::Network => {
                let problem = self.stream.checked().err()?;
                (problem.field.label(), problem.reason, problem.prompt)
            }
            NewInputKind::Capture => {
                let problem = self.capture.checked().err()?;
                (problem.field.label(), problem.reason, problem.prompt)
            }
            NewInputKind::SystemAudio => {
                let problem = self.system_audio.checked().err()?;
                (problem.field.label(), problem.reason, problem.prompt)
            }
            NewInputKind::Image => {
                let problem = self.image.checked().err()?;
                (problem.field.label(), problem.reason, problem.prompt)
            }
            NewInputKind::Slideshow => {
                let problem = self.slideshow.checked().err()?;
                (problem.field.label(), problem.reason, problem.prompt)
            }
            NewInputKind::MediaList => {
                let reason = self.media_list.items().err()?;
                (Msg::MlFiles, reason, self.media_list.text.trim().is_empty())
            }
            NewInputKind::ScreenCapture => {
                let problem = self.screen_capture.checked().err()?;
                (problem.field.label(), problem.reason, problem.prompt)
            }
        };
        Some(FieldProblem {
            field: problem.0,
            reason: problem.1,
            prompt: problem.2,
        })
    }
}

/// The footer line of the Add input dialog for a blocked add: a short
/// pointer to the field to fix when the reason belongs to one (the reason
/// itself shows under that field), else the reason; and the full
/// `Unavailable: …` line for its hover.
#[must_use]
pub fn add_input_summary(
    l: Locale,
    draft: &AddInputDraft,
    taken: &[&str],
    reason: &str,
) -> (String, String) {
    let full = crate::i18n::unavailable(l, reason);
    let field = if input_name_problem(&draft.name, taken) == Some(reason) {
        Some(Msg::AddInputName)
    } else {
        draft
            .source_problem()
            .filter(|problem| problem.reason == reason && !problem.prompt)
            .map(|problem| problem.field)
    };
    let short = field.map_or_else(
        || full.clone(),
        |field| l.format(Msg::AddInputFixField, &[("field", Arg::Str(l.text(field)))]),
    );
    (short, full)
}

/// Suggests a unique name: the kind's base name and the lowest number not
/// already used by an input or an add in flight.
#[must_use]
pub fn suggested_input_name(kind: NewInputKind, taken: &[&str]) -> String {
    localized_input_name(Locale::ENGLISH, kind, taken)
}

/// [`suggested_input_name`] with the base name in the console language
/// (`Color sólido 1` in Spanish). The name is project data, so it is only a
/// suggestion the operator may edit.
#[must_use]
pub fn localized_input_name(l: Locale, kind: NewInputKind, taken: &[&str]) -> String {
    let base = l.text(kind.base_name_key());
    // One of the first `taken.len() + 1` numbers is always free.
    (1..=taken.len() + 1)
        .map(|number| format!("{base} {number}"))
        .find(|name| !taken.contains(&name.as_str()))
        .unwrap_or_else(|| base.to_owned())
}

/// Why a new input's name would be refused, if it would be.
#[must_use]
pub fn input_name_problem(name: &str, taken: &[&str]) -> Option<&'static str> {
    let name = name.trim();
    if name.is_empty() {
        Some(InputRefusal::NameEmpty.english())
    } else if name.len() > MAX_INPUT_NAME_BYTES {
        Some(InputRefusal::NameTooLong.english())
    } else if taken.contains(&name) {
        Some(InputRefusal::NameTaken.english())
    } else {
        None
    }
}

/// Availability of Add input or of removing one input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CatalogueAvailability {
    pub enabled: bool,
    /// Why the action is unavailable; empty when enabled.
    pub reason: &'static str,
    /// Right-column menu marker (`LOCKED`, `PGM`, `PVW`, `IN USE`), if any.
    pub mark: Option<&'static str>,
}

impl CatalogueAvailability {
    const AVAILABLE: Self = Self {
        enabled: true,
        reason: "",
        mark: None,
    };

    const fn blocked(reason: &'static str, mark: Option<&'static str>) -> Self {
        Self {
            enabled: false,
            reason,
            mark,
        }
    }

    /// Whether a padlock is what blocks the action.
    #[must_use]
    pub fn locked(self) -> bool {
        self.mark == Some(Msg::Locked.en())
    }
}

/// Add input availability, in the order an operator would fix it:
/// connection, synchronized state, `edit_project`, the project padlock, then
/// the input limit (counting adds still in flight).
#[must_use]
pub fn add_input_availability(
    gate: ControlGate,
    view: Option<&ClientView>,
    adds_in_flight: usize,
) -> CatalogueAvailability {
    if let Some(refusal) = gate.control_refusal(ControlPermission::EditProject) {
        return CatalogueAvailability::blocked(refusal.english(), None);
    }
    let Some(view) = view else {
        return CatalogueAvailability::blocked(
            InputRefusal::Session(Refusal::NotSynchronized).english(),
            None,
        );
    };
    if view.edit_locks.project {
        return CatalogueAvailability::blocked(PROJECT_LOCKED_REASON, Some(Msg::Locked.en()));
    }
    if view.inputs.len() + adds_in_flight >= MAX_LIVE_INPUTS {
        return CatalogueAvailability::blocked(INPUT_LIMIT_REASON, None);
    }
    CatalogueAvailability::AVAILABLE
}

/// Why the replicated state keeps `input` from being removed, mirroring the
/// server's rule: desired or realized Program or Preview, a manual transition
/// endpoint, a Stinger slot's media, an overlay on air, or an overlay queue.
#[must_use]
pub fn input_usage_reason(view: &ClientView, input: InputId) -> Option<&'static str> {
    input_usage(view, input).map(|usage| match usage {
        InputUsage::OnProgram => ON_PROGRAM_REASON,
        InputUsage::OnPreview => ON_PREVIEW_REASON,
        InputUsage::InTransition => IN_TRANSITION_REASON,
        InputUsage::StingerMedia => STINGER_MEDIA_REASON,
        InputUsage::OverlayOnAir => OVERLAY_ON_AIR_REASON,
        InputUsage::OverlayQueued => OVERLAY_QUEUED_REASON,
    })
}

/// Remove availability for one input: session gates, the padlocks, a removal
/// already in flight, then the live references the server refuses.
#[must_use]
pub fn remove_input_availability(
    gate: ControlGate,
    view: Option<&ClientView>,
    input: InputId,
    removal_in_flight: bool,
) -> CatalogueAvailability {
    let gate = InputGate::from_control(gate);
    let workflow = InputWorkflowState {
        pending_removals: removal_in_flight.then_some(input).into_iter().collect(),
        ..InputWorkflowState::new()
    };
    let Err(refusal) = gate.resolve(view, &workflow, InputIntent::Remove { input }) else {
        return CatalogueAvailability::AVAILABLE;
    };
    let mark = match refusal {
        InputRefusal::ProjectLocked | InputRefusal::InputLocked => Some(Msg::Locked.en()),
        InputRefusal::RemovalPending => Some(Msg::Pending.en()),
        InputRefusal::InUse(InputUsage::OnProgram) => Some("PGM"),
        InputRefusal::InUse(InputUsage::OnPreview) => Some("PVW"),
        InputRefusal::InUse(_) => Some(Msg::InUse.en()),
        _ => None,
    };
    let reason = match refusal {
        InputRefusal::ProjectLocked => PROJECT_LOCKED_REASON,
        InputRefusal::InputLocked => INPUT_LOCKED_REASON,
        InputRefusal::RemovalPending => REMOVAL_PENDING_REASON,
        InputRefusal::InUse(usage) => match usage {
            InputUsage::OnProgram => ON_PROGRAM_REASON,
            InputUsage::OnPreview => ON_PREVIEW_REASON,
            InputUsage::InTransition => IN_TRANSITION_REASON,
            InputUsage::StingerMedia => STINGER_MEDIA_REASON,
            InputUsage::OverlayOnAir => OVERLAY_ON_AIR_REASON,
            InputUsage::OverlayQueued => OVERLAY_QUEUED_REASON,
        },
        other => other.english(),
    };
    CatalogueAvailability::blocked(reason, mark)
}

/// The stable reason code of a refused add or remove (`input_in_use`): the
/// typed reason's kind, else the field issue's code, else the rejection's.
#[must_use]
pub fn catalogue_refusal_code(refusal: &CatalogueRefusal) -> &str {
    match &refusal.typed_reason {
        Some(reason) => reason.kind(),
        None => refusal.reason.as_deref().unwrap_or(refusal.code.as_str()),
    }
}

/// Words a refused add or remove for its toast in the console language: the
/// action, what it means for this input, and what to do next. The stable
/// reason code stays out of the sentence (it is the toast's hover detail,
/// [`catalogue_refusal_code`]). A typed reason (Protocol 2.45) is worded from
/// its parameters; a refusal without one is worded from its stable
/// field-issue code, and a daemon detail the console does not recognise
/// passes through.
#[must_use]
pub fn catalogue_refusal_message(l: Locale, refusal: &CatalogueRefusal, name: &str) -> String {
    let lead = if refusal.request.is_add() {
        Msg::AddRefused
    } else {
        Msg::RemoveRefused
    };
    let code = catalogue_refusal_code(refusal);
    let named = |msg: Msg| l.format(msg, &[("name", Arg::Str(name))]);
    let input = refusal.request.input();
    // The refused input is named by the operator's name; others by number.
    let input_names = |id: u128| (id == input.get().get()).then(|| name.to_owned());
    let advice = match &refusal.typed_reason {
        Some(RefusalReason::DuplicateId {
            kind: fm_protocol::IdKind::Input,
            id,
        }) => l.format(
            Msg::RefuseDuplicateInput,
            &[("input", Arg::Str(&id.to_string()))],
        ),
        Some(RefusalReason::BoundsExceeded { field, max }) if field == "inputs" => {
            l.format(Msg::RefuseTooManyInputs, &[("limit", Arg::Plain(*max))])
        }
        Some(RefusalReason::UnknownId {
            kind: fm_protocol::IdKind::Input,
            id,
        }) if *id == input.get().get() => named(Msg::RefuseUnknownInput),
        Some(RefusalReason::DuplicateName) => named(Msg::RefuseDuplicateName),
        Some(RefusalReason::ProjectLocked) => l.text(Msg::RefuseProjectLocked).to_owned(),
        Some(RefusalReason::InputLocked { input: locked }) if *locked == input.get().get() => {
            named(Msg::RefuseInputLocked)
        }
        Some(RefusalReason::RuntimeUnsupported) => l.text(Msg::RefuseUnavailable).to_owned(),
        Some(reason) => crate::i18n::refusal_reason_text(l, reason, &input_names),
        None => match code {
            "duplicate_input" => l.format(
                Msg::RefuseDuplicateInput,
                &[("input", Arg::Str(&input.to_string()))],
            ),
            "too_many_inputs" => l.format(
                Msg::RefuseTooManyInputs,
                &[("limit", Arg::Plain(MAX_LIVE_INPUTS as u64))],
            ),
            "unknown_input" => named(Msg::RefuseUnknownInput),
            "invalid_name" => l.text(Msg::RefuseInvalidName).to_owned(),
            "duplicate_name" => named(Msg::RefuseDuplicateName),
            "project_locked" => l.text(Msg::RefuseProjectLocked).to_owned(),
            "input_locked" => named(Msg::RefuseInputLocked),
            "unavailable" => l.text(Msg::RefuseUnavailable).to_owned(),
            "unsupported_scheme" => l.text(Msg::RsnUnsupportedScheme).to_owned(),
            _ => refusal.message.clone(),
        },
    };
    l.format(lead, &[("advice", Arg::Str(&advice))])
}

/// Parses space-separated `name:parameter,parameter` alias effect tokens.
///
/// # Errors
///
/// Returns [`Msg::AddInputAliasEffectsInvalid`] when a token is malformed,
/// has more than [`fm_protocol::MAX_SCENE_LAYER_EFFECTS`] effects, or a
/// wire effect is invalid.
pub fn parse_alias_effects(value: &str) -> Result<Vec<WireLayerEffect>, Msg> {
    let mut effects = Vec::new();
    for token in value.split_whitespace() {
        if effects.len() == fm_protocol::MAX_SCENE_LAYER_EFFECTS {
            return Err(Msg::AddInputAliasEffectsInvalid);
        }
        let (name, parameters) = token.split_once(':').unwrap_or((token, ""));
        let parameters = if parameters.is_empty() {
            Vec::new()
        } else {
            parameters
                .split(',')
                .map(|parameter| {
                    parameter
                        .parse::<i32>()
                        .map_err(|_| Msg::AddInputAliasEffectsInvalid)
                })
                .collect::<Result<Vec<_>, _>>()?
        };
        let effect = WireLayerEffect {
            name: name.to_owned(),
            parameters,
        };
        if !effect.is_valid() {
            return Err(Msg::AddInputAliasEffectsInvalid);
        }
        effects.push(effect);
    }
    Ok(effects)
}

/// Formats an effect list as the space-separated editor draft.
#[must_use]
pub fn format_alias_effects(effects: &[WireLayerEffect]) -> String {
    effects
        .iter()
        .map(|effect| {
            if effect.parameters.is_empty() {
                effect.name.clone()
            } else {
                format!(
                    "{}:{}",
                    effect.name,
                    effect
                        .parameters
                        .iter()
                        .map(i32::to_string)
                        .collect::<Vec<_>>()
                        .join(",")
                )
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;
    use std::collections::BTreeMap;

    use fm_command::Revision;
    use fm_protocol::{
        EditHistoryStatus, EngineIdentity, FadeToBlackCurve, FadeToBlackPosition, FadeToBlackState,
        StreamRealizedState, TransitionFavoriteStatus,
    };
    use fm_types::ProjectId;

    use super::*;
    use crate::{
        BusSelection, EditLocks, InputLifecycleStatus, ManualTransitionStatus, ProjectCursor,
        StreamStatus, SwitcherState,
    };

    #[test]
    fn suggested_names_and_name_problems_follow_the_console_language() {
        assert_eq!(
            suggested_input_name(NewInputKind::Solid, &[]),
            "Solid Colour 1"
        );
        assert_eq!(
            suggested_input_name(NewInputKind::Solid, &["Solid Colour 1", "Solid Colour 3"]),
            "Solid Colour 2"
        );
        assert_eq!(
            suggested_input_name(NewInputKind::Bars, &["Solid Colour 1"]),
            "Colour Bars 1"
        );
        assert_eq!(
            suggested_input_name(NewInputKind::Replay, &[]),
            "Replay Input 1"
        );
        let spanish = Locale::new(crate::i18n::Language::Spanish);
        assert_eq!(
            localized_input_name(spanish, NewInputKind::Solid, &["Color sólido 1"]),
            "Color sólido 2"
        );
        assert_eq!(
            input_name_problem("Bars 1", &["Bars 1"]),
            Some(InputRefusal::NameTaken.english())
        );
        assert_eq!(
            input_name_problem("   ", &[]),
            Some(InputRefusal::NameEmpty.english())
        );
        assert_eq!(
            input_name_problem(&"x".repeat(MAX_INPUT_NAME_BYTES + 1), &[]),
            Some(InputRefusal::NameTooLong.english())
        );
        assert_eq!(
            input_name_problem(&"x".repeat(MAX_INPUT_NAME_BYTES), &[]),
            None
        );
        assert_eq!(NewInputKind::Solid.key_label(), Msg::KindSolidKey);
        assert_eq!(NewInputKind::Alias.description(), Msg::KindAliasHover);
    }

    #[test]
    fn alias_effects_round_trip_and_refuse_invalid_tokens() {
        let effects = parse_alias_effects("saturation:-50 brightness_contrast:10,-5").unwrap();
        assert_eq!(
            format_alias_effects(&effects),
            "saturation:-50 brightness_contrast:10,-5"
        );
        assert_eq!(
            parse_alias_effects("saturation:x"),
            Err(Msg::AddInputAliasEffectsInvalid)
        );
        assert!(parse_alias_effects("saturation:3,").is_err());
    }

    #[test]
    fn availability_and_refusal_wording_use_session_and_view_rules() {
        let ready = ControlGate::new(
            crate::StudioConnectionStatus::Ready,
            true,
            crate::SessionPermissions::all(),
        );
        let disconnected = ControlGate::new(
            crate::StudioConnectionStatus::Disconnected,
            false,
            crate::SessionPermissions::all(),
        );
        assert_eq!(
            add_input_availability(disconnected, None, 0).reason,
            "there is no control connection"
        );
        assert_eq!(
            add_input_availability(ready, None, 0).reason,
            InputRefusal::Session(Refusal::NotSynchronized).english()
        );
        let refusal = CatalogueRefusal {
            command_id: "c1".into(),
            request: CatalogueRequest::Add {
                input: InputId::new(core::num::NonZeroU128::new(1).unwrap()),
                name: "Cam".into(),
            },
            code: "invalid_command".into(),
            reason: Some("duplicate_name".into()),
            message: "duplicate name".into(),
            typed_reason: None,
        };
        assert_eq!(catalogue_refusal_code(&refusal), "duplicate_name");
        assert!(
            catalogue_refusal_message(Locale::ENGLISH, &refusal, "Cam").starts_with("Add refused:")
        );
    }

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    #[allow(clippy::too_many_lines)] // one complete deterministic replicated view
    fn fixture_view() -> ClientView {
        let inputs = vec![input(1), input(2), input(3)];
        let input_names = vec!["One".into(), "Two".into(), "Three".into()];
        let selection = BusSelection::new(input(1), input(2));
        let live = FadeToBlackState {
            target_active: false,
            position: FadeToBlackPosition::LIVE,
        };
        ClientView {
            cursor: ProjectCursor {
                project_id: ProjectId::new(NonZeroU128::new(1).unwrap()),
                engine: EngineIdentity {
                    engine_id: "e".into(),
                    state_epoch: 1,
                    log_id: "l".into(),
                },
                revision: Revision::new(1),
            },
            show_name: "Show".into(),
            inputs: inputs.clone(),
            input_names,
            outputs: Vec::new(),
            input_audio_strips: Vec::new(),
            stingers: Vec::new(),
            streams: vec![StreamStatus {
                target: NonZeroU128::new(9).unwrap(),
                name: "Main".into(),
                desired_running: false,
                realized: StreamRealizedState::Stopped,
                detail: None,
            }],
            recordings: Vec::new(),
            desired_overlays: Vec::new(),
            realized_overlays: Vec::new(),
            switcher: SwitcherState {
                desired: selection,
                realized: selection,
                desired_manual_transition: ManualTransitionStatus::Inactive,
                realized_manual_transition: ManualTransitionStatus::Inactive,
                desired_fade_to_black: live,
                realized_fade_to_black: live,
                runtime_generation: Some(1),
            },
            edit_locks: EditLocks::default(),
            edit_history: EditHistoryStatus::EMPTY,
            transition_favorites: TransitionFavoriteStatus::defaults(),
            input_lifecycle: inputs
                .iter()
                .map(|_| InputLifecycleStatus::default())
                .collect(),
            input_categories: Vec::new(),
            audio_mixer: fm_protocol::AudioMixerStatus::default(),
            fade_to_black_excluded_outputs: Vec::new(),
            fade_to_black_output_durations: Vec::new(),
            fade_to_black_curve: FadeToBlackCurve::default(),
            safe_area_guides: fm_protocol::WireSafeAreaGuides::default(),
            scope_monitor: fm_protocol::WireScopeMonitorSettings::default(),
            logical_outputs: Vec::new(),
            secondary_mixes: Vec::new(),
            secondary_mix_states: Vec::new(),
            input_video_delays: Vec::new(),
            frozen_inputs: Vec::new(),
            display_outputs: Vec::new(),
            display_output_states: Vec::new(),
            display_inventory: None,
            network_streams: Vec::new(),
            capture_inputs: Vec::new(),
            capture_inventory: None,
            system_audio_inputs: Vec::new(),
            system_audio_inventory: None,
            audio_output_inventory: None,
            web_access: None,
            still_inputs: BTreeMap::new(),
            paged: BTreeMap::new(),
            screen_capture_inputs: Vec::new(),
            screen_capture_inventory: None,
            stream_targets: Vec::new(),
            live_lan: fm_protocol::LiveLanEntry::default(),
            live_lan_status: fm_protocol::LiveLanStatus::default(),
            alert_rules: Vec::new(),
        }
    }

    #[test]
    fn tracker_submits_names_ids_and_resolves_success() {
        let view = fixture_view();
        let mut tracker = CatalogueTracker::default();
        let pending = tracker.submit(
            CatalogueRequest::Add {
                input: input(5),
                name: "Colour Bars 1".into(),
            },
            "Colour Bars 1".into(),
        );
        assert_eq!(pending.key, "input-catalogue-0");
        assert_eq!(pending.kind, ToastKind::Pending);
        assert_eq!(pending.message, "Adding \"Colour Bars 1\" as input 5…");
        assert_eq!(tracker.first_add_name(), Some("Colour Bars 1"));
        assert_eq!(tracker.adds_in_flight(&[]), 1);
        let client_pending = vec![CatalogueRequest::Add {
            input: input(6),
            name: "Bars".into(),
        }];
        let names = tracker.taken_names(Some(&view), &client_pending);
        assert!(names.contains(&"Colour Bars 1"));
        assert!(names.contains(&"Bars"));
        assert!(names.contains(&"One"));
        let ids = tracker.taken_ids(&view, &client_pending);
        assert!(ids.contains(&input(1)));
        assert!(ids.contains(&input(5)));
        assert!(ids.contains(&input(6)));
        assert_eq!(tracker.adds_in_flight(&client_pending), 2);

        let mut added = view;
        added.inputs.push(input(5));
        added.input_names.push("Colour Bars 1".into());
        let outcomes = tracker.observe(
            CatalogueObservation {
                view: Some(&added),
                pending: &[],
                refusal: None,
                error: None,
                ready: true,
            },
            16,
        );
        assert_eq!(
            outcomes,
            CatalogueOutcomes {
                toasts: vec![CatalogueToast {
                    key: pending.key,
                    kind: ToastKind::Success,
                    message:
                        "Added \"Colour Bars 1\" as input 5 at position 4. Undo removes it again."
                            .into(),
                    detail: None,
                }],
                refusal_announced: false,
            }
        );
        assert_eq!(tracker.adds_in_flight(&[]), 0);
    }

    #[test]
    fn tracker_words_removal_refusals_and_resolves_them_once() {
        let view = fixture_view();
        let mut tracker = CatalogueTracker::default();
        tracker.submit(
            CatalogueRequest::Remove { input: input(3) },
            "Solid Colour 1".into(),
        );
        assert!(tracker.removal_in_flight(&[], input(3)));
        let refusal = CatalogueRefusal {
            command_id: "c-1".into(),
            request: CatalogueRequest::Remove { input: input(3) },
            code: "conflict".into(),
            reason: Some("input_in_use".into()),
            message: "input 3 cannot be removed: it is the source of overlay 2".into(),
            typed_reason: Some(RefusalReason::InputInUse {
                input: 3,
                usage: fm_protocol::InputUse::Overlay { channel: 2 },
            }),
        };
        let observation = CatalogueObservation {
            view: Some(&view),
            pending: &[],
            refusal: Some(&refusal),
            error: None,
            ready: true,
        };
        let outcomes = tracker.observe(observation, 16);
        assert!(outcomes.refusal_announced);
        assert_eq!(outcomes.toasts.len(), 1);
        assert_eq!(outcomes.toasts[0].kind, ToastKind::Error);
        assert_eq!(
            outcomes.toasts[0].message,
            "Remove refused: \"Solid Colour 1\" is the source of overlay 2. \
             Take the overlay off or clear its queue first."
        );
        assert_eq!(
            outcomes.toasts[0].detail.as_deref(),
            Some("Reason code: input_in_use")
        );
        assert!(!tracker.removal_in_flight(&[], input(3)));
        assert_eq!(
            tracker.observe(observation, 16),
            CatalogueOutcomes::default()
        );
    }

    #[test]
    fn tracker_times_out_unconfirmed_requests_and_words_untracked_refusals() {
        let view = fixture_view();
        let base = CatalogueObservation {
            view: Some(&view),
            pending: &[],
            refusal: None,
            error: None,
            ready: true,
        };
        let mut timed = CatalogueTracker::default();
        timed.submit(CatalogueRequest::Remove { input: input(3) }, "Solid".into());
        assert!(
            timed
                .observe(base, CATALOGUE_TIMEOUT_MS - 1)
                .toasts
                .is_empty()
        );
        assert!(
            timed
                .observe(
                    CatalogueObservation {
                        ready: false,
                        ..base
                    },
                    10,
                )
                .toasts
                .is_empty()
        );
        let outcomes = timed.observe(base, 1);
        assert_eq!(outcomes.toasts[0].kind, ToastKind::Error);
        assert!(outcomes.toasts[0].message.starts_with(
            "Removal of \"Solid\" was not confirmed after 15 s: no result from the daemon"
        ));

        let mut applied = CatalogueTracker::default();
        applied.submit(
            CatalogueRequest::Add {
                input: input(5),
                name: "Bars".into(),
            },
            "Bars".into(),
        );
        let pending = vec![CatalogueRequest::Add {
            input: input(5),
            name: "Bars".into(),
        }];
        assert!(
            applied
                .observe(
                    CatalogueObservation {
                        pending: &pending,
                        ..base
                    },
                    16,
                )
                .toasts
                .is_empty()
        );
        let outcomes = applied.observe(
            CatalogueObservation {
                error: Some("Command rejected (conflict): busy"),
                ..base
            },
            16,
        );
        assert_eq!(
            outcomes.toasts[0].message,
            "Add of \"Bars\" was not applied: Command rejected (conflict): busy"
        );

        let mut untracked = CatalogueTracker::default();
        let refusal = CatalogueRefusal {
            command_id: "c-9".into(),
            request: CatalogueRequest::Add {
                input: input(5),
                name: "Cam".into(),
            },
            code: "conflict".into(),
            reason: Some("duplicate_name".into()),
            message: "input name is already in use".into(),
            typed_reason: None,
        };
        let outcomes = untracked.observe(
            CatalogueObservation {
                view: None,
                pending: &[],
                refusal: Some(&refusal),
                error: None,
                ready: true,
            },
            16,
        );
        assert!(outcomes.refusal_announced);
        assert_eq!(
            outcomes.toasts[0].message,
            "Add refused: Another input is already named \"Cam\"; pick another."
        );
    }

    #[test]
    fn add_input_drafts_suggest_validate_and_summarize_sources() {
        let rate = FrameRate::new(25, 1).unwrap();
        let mut draft = AddInputDraft::new(
            Locale::ENGLISH,
            rate,
            7,
            Some(input(1)),
            &["Solid Colour 1"],
        );
        assert_eq!(draft.name, "Solid Colour 2");
        assert!(draft.focus_pending);
        assert_eq!(draft.alias_target, Some(input(1)));
        assert_eq!(draft.color, DEFAULT_SOLID_COLOUR);
        assert_eq!(draft.slideshow.rate, rate);
        assert_eq!(draft.slideshow.seed, 7);
        draft.color = InputColour::new(1, 2, 3);
        assert_eq!(
            draft.source(),
            Ok(LiveInputSource::Solid {
                red: 1,
                green: 2,
                blue: 3,
                alpha: 255,
            })
        );

        draft.set_kind(NewInputKind::Bars, &[]);
        assert_eq!(draft.name, "Colour Bars 1");
        assert_eq!(draft.source(), Ok(LiveInputSource::Bars));
        draft.name = "  Test Card ".into();
        draft.name_edited = true;
        draft.set_kind(NewInputKind::Solid, &["Solid Colour 1"]);
        assert_eq!(draft.name, "  Test Card ");

        let (short, full) = add_input_summary(
            Locale::ENGLISH,
            &draft,
            &["Test Card"],
            InputRefusal::NameTaken.english(),
        );
        assert_eq!(short, "Fix the field marked in red: Name");
        assert_eq!(full, "Unavailable: another input already uses this name");

        draft.set_kind(NewInputKind::MediaList, &[]);
        assert_eq!(draft.source(), Err("add at least one file"));
        assert!(
            draft
                .source_problem()
                .is_some_and(|problem| problem.prompt && problem.field == Msg::MlFiles)
        );

        draft.set_kind(NewInputKind::Alias, &[]);
        draft.alias_target = None;
        assert_eq!(draft.source(), Err(Msg::AddInputAliasRequired.en()));
        draft.alias_target = Some(input(1));
        draft.alias_effects = "saturation:10".into();
        draft.alias_crop = true;
        draft.alias_crop_width = 100;
        draft.alias_crop_height = 100;
        draft.alias_mask = true;
        draft.alias_mask_width = 150;
        draft.alias_mask_height = 100;
        assert_eq!(draft.source(), Err(Msg::AddInputAliasMaskInvalid.en()));
        assert_eq!(
            draft.source_problem().map(|problem| problem.field),
            Some(Msg::AddInputAliasMask)
        );
        draft.alias_mask_width = 100;
        draft.alias_opacity = 128;
        assert_eq!(
            draft.source(),
            Ok(LiveInputSource::Alias {
                target: fm_protocol::WireInputId::from_domain(input(1)),
                crop: Some(fm_protocol::WireLayerCrop {
                    x: 0,
                    y: 0,
                    width: 100,
                    height: 100,
                }),
                effects: vec![WireLayerEffect {
                    name: "saturation".into(),
                    parameters: vec![10],
                }],
                opacity: 128,
                mask: Some(fm_protocol::WireLayerMask {
                    x: 0,
                    y: 0,
                    width: 100,
                    height: 100,
                    invert: false,
                }),
            })
        );
    }
}
