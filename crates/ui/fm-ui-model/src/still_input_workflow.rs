//! Still image and slideshow form drafts and validation (IN-008, IN-009).
//!
//! The Add input dialog's Image form takes one picture and how it is placed;
//! the Slideshow form takes a folder or a list of pictures with captions,
//! slide timing, transition, Ken Burns, ordering, looping, and auto-advance.
//! The drafts, cleaned paths, field problems, and exact validation rules live
//! here so any shell can build identical server requests and diagnostics.

use fm_protocol::{
    ImageInputConfig, SlideOrder, SlideTransitionStyle, SlideshowConfig, SlideshowItem,
    SlideshowSource,
};
use fm_types::{FrameRate, OutputScaling};

use crate::i18n::Msg;
use crate::network_stream_workflow::FieldProblem;

/// The field of the Image or Slideshow form a problem belongs to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StillField {
    Picture,
    Folder,
    Pictures,
}

impl StillField {
    /// The field's label, as the form shows it.
    #[must_use]
    pub const fn label(self) -> Msg {
        match self {
            Self::Picture => Msg::StPicture,
            Self::Folder => Msg::StFolder,
            Self::Pictures => Msg::StPictures,
        }
    }
}

/// A typed path: trimmed, without surrounding quotes, and a `file://` URL
/// as its path.
#[must_use]
pub fn clean_path(text: &str) -> String {
    let mut path = text.trim();
    for quote in ['"', '\''] {
        if path.len() >= 2 && path.starts_with(quote) && path.ends_with(quote) {
            path = path[1..path.len() - 1].trim();
        }
    }
    path.strip_prefix("file://").unwrap_or(path).to_owned()
}

/// The Image form of the Add input dialog.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ImageDraft {
    pub path: String,
    pub fit: OutputScaling,
}

impl ImageDraft {
    /// The configuration the server would accept, or the field to fix and
    /// why.
    ///
    /// # Errors
    ///
    /// Returns the field and English catalog reason of the first invalid
    /// value.
    pub fn checked(&self) -> Result<ImageInputConfig, FieldProblem<StillField>> {
        let path = clean_path(&self.path);
        if path.is_empty() {
            return Err(FieldProblem::prompt(
                StillField::Picture,
                Msg::StReasonPictureEmpty.en(),
            ));
        }
        if !fm_types::still::is_image_file_name(&path) {
            return Err(FieldProblem::error(
                StillField::Picture,
                Msg::StReasonPictureType.en(),
            ));
        }
        let config = ImageInputConfig::new(path, self.fit);
        config
            .validate_request()
            .map_err(|_| FieldProblem::error(StillField::Picture, Msg::StReasonPathInvalid.en()))?;
        Ok(config)
    }

    /// The configuration, or why not (an English catalog reason).
    ///
    /// # Errors
    ///
    /// Returns the English catalog reason when the form is not valid.
    pub fn config(&self) -> Result<ImageInputConfig, &'static str> {
        self.checked().map_err(|problem| problem.reason)
    }
}

/// The Slideshow form of the Add input dialog.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::struct_excessive_bools)]
pub struct SlideshowDraft {
    /// A folder; otherwise a list of pictures.
    pub folder_mode: bool,
    pub folder: String,
    /// One picture per line, `path | caption` for a caption.
    pub pictures: String,
    pub slide_seconds: f64,
    pub transition: SlideTransitionStyle,
    pub fade_seconds: f64,
    pub ken_burns: bool,
    pub random: bool,
    pub loop_show: bool,
    pub auto_advance: bool,
    pub fit: OutputScaling,
    /// The show's frame rate, which turns seconds into frames.
    pub rate: FrameRate,
    /// The random order's seed, fixed when the form opened.
    pub seed: u64,
}

// The seconds fields only ever hold finite numbers (the form's ranges), so
// equality is reflexive.
impl Eq for SlideshowDraft {}

impl SlideshowDraft {
    /// A draft with the form's defaults for `rate` and random `seed`.
    #[must_use]
    pub fn new(rate: FrameRate, seed: u64) -> Self {
        Self {
            folder_mode: true,
            folder: String::new(),
            pictures: String::new(),
            slide_seconds: 5.0,
            transition: SlideTransitionStyle::Fade,
            fade_seconds: 1.0,
            ken_burns: false,
            random: false,
            loop_show: true,
            auto_advance: true,
            fit: OutputScaling::Fit,
            rate,
            seed,
        }
    }

    /// Whole frames of `seconds` at the show's rate, at least one.
    fn frames(&self, seconds: f64) -> u32 {
        let fps = f64::from(self.rate.numerator()) / f64::from(self.rate.denominator().max(1));
        let frames = (seconds * fps).round();
        if frames < 1.0 {
            1
        } else if frames >= f64::from(u32::MAX) {
            u32::MAX
        } else {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let frames = frames as u32;
            frames
        }
    }

    /// The pictures of the list, each with its caption.
    fn items(&self) -> Vec<SlideshowItem> {
        self.pictures
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| match line.split_once(" | ") {
                Some((path, caption)) if !caption.trim().is_empty() => {
                    SlideshowItem::new(clean_path(path)).with_caption(caption.trim())
                }
                Some((path, _)) => SlideshowItem::new(clean_path(path)),
                None => SlideshowItem::new(clean_path(line)),
            })
            .collect()
    }

    /// The configuration the server would accept, or the field to fix and
    /// why.
    ///
    /// # Errors
    ///
    /// Returns the field and English catalog reason of the first invalid
    /// value.
    pub fn checked(&self) -> Result<SlideshowConfig, FieldProblem<StillField>> {
        let source = if self.folder_mode {
            let folder = clean_path(&self.folder);
            let folder = folder.trim_end_matches(['/', '\\']).to_owned();
            if folder.is_empty() {
                return Err(FieldProblem::prompt(
                    StillField::Folder,
                    Msg::StReasonFolderEmpty.en(),
                ));
            }
            if !fm_types::still::request_uri_is_valid(
                &folder,
                fm_types::still::MAX_SLIDESHOW_FOLDER_BYTES,
            ) {
                return Err(FieldProblem::error(
                    StillField::Folder,
                    Msg::StReasonPathInvalid.en(),
                ));
            }
            SlideshowSource::Folder { asset_uri: folder }
        } else {
            let items = self.items();
            if items.is_empty() {
                return Err(FieldProblem::prompt(
                    StillField::Pictures,
                    Msg::StReasonPicturesEmpty.en(),
                ));
            }
            if items.len() > fm_types::still::MAX_SLIDESHOW_ITEMS {
                return Err(FieldProblem::error(
                    StillField::Pictures,
                    Msg::StReasonPicturesTooMany.en(),
                ));
            }
            if items
                .iter()
                .any(|item| !fm_types::still::is_image_file_name(&item.asset_uri))
            {
                return Err(FieldProblem::error(
                    StillField::Pictures,
                    Msg::StReasonPictureType.en(),
                ));
            }
            SlideshowSource::List(items)
        };
        let config = SlideshowConfig {
            source,
            slide_frames: self
                .frames(self.slide_seconds)
                .min(fm_types::still::MAX_SLIDE_FRAMES),
            transition: self.transition,
            transition_frames: self
                .frames(self.fade_seconds)
                .min(fm_types::still::MAX_SLIDE_TRANSITION_FRAMES),
            ken_burns: self.ken_burns,
            order: if self.random {
                SlideOrder::Random { seed: self.seed }
            } else {
                SlideOrder::Ordered
            },
            loop_show: self.loop_show,
            auto_advance: self.auto_advance,
            fit: self.fit,
        };
        config.validate_request().map_err(|_| {
            FieldProblem::error(
                if self.folder_mode {
                    StillField::Folder
                } else {
                    StillField::Pictures
                },
                Msg::StReasonPathInvalid.en(),
            )
        })?;
        Ok(config)
    }

    /// The configuration, or why not (an English catalog reason).
    ///
    /// # Errors
    ///
    /// Returns the English catalog reason when the form is not valid.
    pub fn config(&self) -> Result<SlideshowConfig, &'static str> {
        self.checked().map_err(|problem| problem.reason)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rate() -> FrameRate {
        FrameRate::new(25, 1).unwrap()
    }

    #[test]
    fn an_image_needs_a_picture_path() {
        let mut draft = ImageDraft::default();
        assert!(draft.checked().unwrap_err().prompt);
        draft.path = "/photos/notes.txt".into();
        assert_eq!(draft.config(), Err(Msg::StReasonPictureType.en()));
        draft.path = "relative/logo.png".into();
        assert_eq!(draft.config(), Err(Msg::StReasonPathInvalid.en()));
        draft.path = " \"/photos/logo.png\" ".into();
        draft.fit = OutputScaling::Fill;
        assert_eq!(
            draft.config(),
            Ok(ImageInputConfig::new(
                "/photos/logo.png",
                OutputScaling::Fill
            ))
        );
        draft.path = "asset://logo.png".into();
        assert!(draft.config().is_ok());
        assert_eq!(StillField::Picture.label(), Msg::StPicture);
    }

    #[test]
    fn a_slideshow_turns_seconds_into_frames() {
        let mut draft = SlideshowDraft::new(rate(), 7);
        assert!(draft.checked().unwrap_err().prompt);
        draft.folder = "/photos/event/".into();
        draft.slide_seconds = 4.0;
        draft.fade_seconds = 0.5;
        draft.random = true;
        let config = draft.config().unwrap();
        assert_eq!(
            config.source,
            SlideshowSource::Folder {
                asset_uri: "/photos/event".into()
            }
        );
        assert_eq!(config.slide_frames, 100);
        assert_eq!(config.transition_frames, 13);
        assert_eq!(config.order, SlideOrder::Random { seed: 7 });
    }

    #[test]
    fn a_slideshow_list_takes_captions() {
        let mut draft = SlideshowDraft::new(rate(), 1);
        draft.folder_mode = false;
        draft.pictures = "/a/one.jpg\n\n/a/two.png | Second\n".into();
        let config = draft.config().unwrap();
        assert_eq!(
            config.source,
            SlideshowSource::List(vec![
                SlideshowItem::new("/a/one.jpg"),
                SlideshowItem::new("/a/two.png").with_caption("Second"),
            ])
        );
        draft.pictures = "/a/one.mov".into();
        assert_eq!(draft.config(), Err(Msg::StReasonPictureType.en()));
    }
}
