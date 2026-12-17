use crate::{
    Element, ElementId, ElementKind, FieldId, FieldType, FieldValue, FontError, FontFace,
    MAX_FONT_SIZE_PX, MAX_TEXT_OUTLINE_PX, MAX_TEXT_SHADOW_OFFSET_PX, TitleScene, TitleTemplate,
};
use core::fmt;
use fm_animation::ClipError;
use fm_video::ImageFrame;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Maximum number of image assets [`AssetCatalog::with_decoded_image`] will
/// register in one catalog.
///
/// Name-only registrations made with [`AssetCatalog::with_image`] are cheap
/// strings and are not capped; this cap bounds decoded pixel memory together
/// with [`MAX_IMAGE_ASSET_BYTES`]. A rejected registration loses the catalog
/// because the builder consumes it - see [`AssetCatalog::with_decoded_image`].
pub const MAX_IMAGE_ASSETS: usize = 64;

/// Maximum decoded pixel buffer accepted for one image asset, in bytes,
/// measured as `frame.pixels().len()` (stride padding included).
pub const MAX_IMAGE_ASSET_BYTES: usize = 16 * 1024 * 1024;

/// Reasons a decoded image is refused by [`AssetCatalog::with_decoded_image`].
///
/// Every message is bounded: it names the limit and the measured size, never
/// the asset name or any pixel data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageAssetError {
    /// The asset name was empty or only whitespace.
    EmptyName,
    /// The catalog already holds [`MAX_IMAGE_ASSETS`] assets and this is a new
    /// name. Replacing an existing name is always allowed.
    TooManyAssets { maximum: usize },
    /// The decoded frame's pixel buffer exceeds [`MAX_IMAGE_ASSET_BYTES`].
    FrameTooLarge { bytes: usize, maximum: usize },
}

impl fmt::Display for ImageAssetError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyName => formatter.write_str("image asset name is empty"),
            Self::TooManyAssets { maximum } => write!(
                formatter,
                "catalog already holds the maximum {maximum} image assets"
            ),
            Self::FrameTooLarge { bytes, maximum } => write!(
                formatter,
                "image asset buffer is {bytes} bytes, maximum is {maximum}"
            ),
        }
    }
}

impl std::error::Error for ImageAssetError {}

/// Assets a scene may reference: parsed font faces keyed by family name, and
/// image assets keyed by asset name.
///
/// Fonts are owned bytes the caller loaded from a project asset. There is no
/// system font discovery and no fallback chain: a family that is not in the
/// catalog simply does not render, and is reported as missing.
///
/// Images are caller-decoded premultiplied RGBA8 frames. An asset name may be
/// registered without pixels ([`Self::with_image`]); such a name exists for
/// validation and missing-asset reporting but renders the placeholder.
/// Registration never decodes a file: this crate has no image codec.
#[derive(Clone, Default)]
pub struct AssetCatalog {
    fonts: BTreeMap<String, Arc<FontFace>>,
    /// `None` is a name-only registration. Optional frames are behind `Arc` so
    /// cloning the catalog shares pixels instead of copying up to
    /// [`MAX_IMAGE_ASSETS`] x [`MAX_IMAGE_ASSET_BYTES`].
    images: BTreeMap<String, Option<Arc<ImageFrame>>>,
}

impl AssetCatalog {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            fonts: BTreeMap::new(),
            images: BTreeMap::new(),
        }
    }

    /// Registers an already parsed face under a family name.
    #[must_use]
    pub fn with_font(mut self, family: impl Into<String>, face: FontFace) -> Self {
        self.fonts.insert(family.into(), Arc::new(face));
        self
    }

    /// Parses owned font bytes and registers them under a family name.
    ///
    /// # Errors
    ///
    /// Returns [`FontError`] if the bytes are empty, oversized, unparsable, or
    /// metrically unusable.
    pub fn with_font_bytes(
        self,
        family: impl Into<String>,
        bytes: Vec<u8>,
    ) -> Result<Self, FontError> {
        let face = FontFace::from_bytes(bytes)?;
        Ok(self.with_font(family, face))
    }

    /// Registers an asset name that has no decoded pixels yet.
    ///
    /// A name-only asset counts as registered: [`Self::has_image`] is true, the
    /// missing-asset report stays empty for it, and rendering falls back to the
    /// image placeholder. Calling this for a name that already has decoded
    /// pixels leaves those pixels in place; it never downgrades an entry.
    ///
    /// This infallible builder does not enforce [`MAX_IMAGE_ASSETS`], which
    /// exists to bound decoded pixel memory rather than name strings; the cap
    /// is enforced by [`Self::with_decoded_image`].
    #[must_use]
    pub fn with_image(mut self, asset: impl Into<String>) -> Self {
        self.images.entry(asset.into()).or_default();
        self
    }

    /// Registers a caller-decoded premultiplied RGBA8 frame under an asset name,
    /// replacing any earlier name-only or decoded entry of the same name.
    ///
    /// # Errors
    ///
    /// Rejects a name that is empty or only whitespace, a frame whose
    /// `pixels().len()` exceeds [`MAX_IMAGE_ASSET_BYTES`], and a **new** name
    /// when the catalog already holds [`MAX_IMAGE_ASSETS`] assets. Replacing an
    /// existing name always succeeds and does not grow the count, so the number
    /// of registered assets never exceeds the cap through this builder.
    ///
    /// Because the builder consumes `self`, a rejection loses the catalog: the
    /// caller never observes a partially updated state and cannot accidentally
    /// render against a catalog that silently dropped the frame.
    pub fn with_decoded_image(
        mut self,
        asset: impl Into<String>,
        frame: ImageFrame,
    ) -> Result<Self, ImageAssetError> {
        let asset = asset.into();
        if asset.trim().is_empty() {
            return Err(ImageAssetError::EmptyName);
        }
        let bytes = frame.pixels().len();
        if bytes > MAX_IMAGE_ASSET_BYTES {
            return Err(ImageAssetError::FrameTooLarge {
                bytes,
                maximum: MAX_IMAGE_ASSET_BYTES,
            });
        }
        if !self.images.contains_key(&asset) && self.images.len() >= MAX_IMAGE_ASSETS {
            return Err(ImageAssetError::TooManyAssets {
                maximum: MAX_IMAGE_ASSETS,
            });
        }
        self.images.insert(asset, Some(Arc::new(frame)));
        Ok(self)
    }

    /// The catalog without asset `asset` (its pixels and its name), so a
    /// bounded cache may make room for another image.
    #[must_use]
    pub fn without_image(mut self, asset: &str) -> Self {
        self.images.remove(asset);
        self
    }

    /// Every registered image asset name, decoded or name-only, in name
    /// order.
    pub fn image_names(&self) -> impl Iterator<Item = &str> {
        self.images.keys().map(String::as_str)
    }

    /// How many image assets are registered, decoded or name-only (at most
    /// [`MAX_IMAGE_ASSETS`] through [`Self::with_decoded_image`]).
    #[must_use]
    pub fn image_count(&self) -> usize {
        self.images.len()
    }

    #[must_use]
    pub fn has_font(&self, family: &str) -> bool {
        self.fonts.contains_key(family)
    }

    #[must_use]
    pub fn font(&self, family: &str) -> Option<&FontFace> {
        self.fonts.get(family).map(AsRef::as_ref)
    }

    /// Whether an asset name is registered, with or without decoded pixels.
    #[must_use]
    pub fn has_image(&self, asset: &str) -> bool {
        self.images.contains_key(asset)
    }

    /// The decoded pixels registered for an asset name, if any.
    ///
    /// `None` for an unknown name and for a name-only registration.
    #[must_use]
    pub fn image(&self, asset: &str) -> Option<&ImageFrame> {
        self.images.get(asset)?.as_deref()
    }
}

/// Names only: derived `Debug` would print every decoded pixel buffer, up to
/// [`MAX_IMAGE_ASSETS`] x [`MAX_IMAGE_ASSET_BYTES`] bytes of numbers in one log
/// line.
impl fmt::Debug for AssetCatalog {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AssetCatalog")
            .field("fonts", &self.fonts.keys().collect::<Vec<_>>())
            .field("images", &self.images.keys().collect::<Vec<_>>())
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ValidationError {
    ZeroCanvas,
    EmptyTemplateName,
    EmptyFieldName(FieldId),
    EmptyElementName(ElementId),
    DuplicateFieldId(FieldId),
    DuplicateElementId(ElementId),
    ZeroElementBounds(ElementId),
    ZeroFontSize(ElementId),
    /// The font size exceeds [`MAX_FONT_SIZE_PX`]; rendering would refuse
    /// the whole frame with [`crate::RenderError::FontSizeTooLarge`].
    FontSizeTooLarge {
        element: ElementId,
        size_px: u32,
        maximum: u32,
    },
    /// A declared font family is blank and can never resolve to a face.
    EmptyFontFamily(ElementId),
    /// A text, clock, or ticker element carries no font style, so there is no
    /// face to rasterize with.
    MissingFontStyle(ElementId),
    /// An outline width is zero or exceeds [`MAX_TEXT_OUTLINE_PX`].
    TextOutlineWidth {
        element: ElementId,
        width_px: u32,
    },
    /// A drop-shadow offset exceeds [`MAX_TEXT_SHADOW_OFFSET_PX`].
    TextShadowOffset {
        element: ElementId,
        offset_x_px: i32,
        offset_y_px: i32,
    },
    /// Auto-fit names a zero minimum or a minimum above the style's font size.
    AutoFitMinimum {
        element: ElementId,
        min_size_px: u32,
        maximum: u32,
    },
    /// Auto-fit has no font size to fit from.
    AutoFitWithoutFont(ElementId),
    UnknownField {
        element: ElementId,
        field: FieldId,
    },
    IncompatibleField {
        element: ElementId,
        field: FieldId,
        actual: FieldType,
        required: &'static str,
    },
    EmptyImageAsset(FieldId),
    /// The animation clip breaks a structural rule or limit.
    Animation(ClipError<ElementId>),
    /// An animation track targets an element the template does not have.
    AnimationTargetUnknown(ElementId),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MissingFont {
    pub element: ElementId,
    pub family: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MissingImage {
    pub field: FieldId,
    pub asset: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ValidationReport {
    pub errors: Vec<ValidationError>,
    pub missing_fonts: Vec<MissingFont>,
    pub missing_images: Vec<MissingImage>,
}

impl ValidationReport {
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }
}

#[must_use]
pub fn validate_template(template: &TitleTemplate, assets: &AssetCatalog) -> ValidationReport {
    let errors = validate_template_structure(template);
    let values: BTreeMap<_, _> = template
        .fields
        .iter()
        .map(|field| (field.id, &field.default))
        .collect();
    let (missing_fonts, missing_images) = missing_assets(&template.elements, &values, assets);
    ValidationReport {
        errors,
        missing_fonts,
        missing_images,
    }
}

#[must_use]
pub fn validate_scene(scene: &TitleScene, assets: &AssetCatalog) -> ValidationReport {
    let values = scene
        .fields()
        .iter()
        .map(|(id, value)| (*id, value))
        .collect();
    let (missing_fonts, missing_images) = missing_assets(scene.elements(), &values, assets);
    ValidationReport {
        errors: Vec::new(),
        missing_fonts,
        missing_images,
    }
}

pub(crate) fn validate_template_structure(template: &TitleTemplate) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    if template.width == 0 || template.height == 0 {
        errors.push(ValidationError::ZeroCanvas);
    }
    if template.name.trim().is_empty() {
        errors.push(ValidationError::EmptyTemplateName);
    }

    let mut fields = BTreeMap::new();
    for field in &template.fields {
        if field.name.trim().is_empty() {
            errors.push(ValidationError::EmptyFieldName(field.id));
        }
        if fields.insert(field.id, field.field_type()).is_some() {
            errors.push(ValidationError::DuplicateFieldId(field.id));
        }
        if matches!(&field.default, FieldValue::Image(image) if image.asset.trim().is_empty()) {
            errors.push(ValidationError::EmptyImageAsset(field.id));
        }
    }

    let mut elements = BTreeSet::new();
    for element in &template.elements {
        if !elements.insert(element.id) {
            errors.push(ValidationError::DuplicateElementId(element.id));
        }
        validate_element(element, &fields, &mut errors);
    }

    let clip = &template.animation.clip;
    if let Err(error) = clip.validate() {
        errors.push(ValidationError::Animation(error));
    }
    let mut unknown = BTreeSet::new();
    for track in clip.tracks() {
        let target = track.key.target;
        if !elements.contains(&target) && unknown.insert(target) {
            errors.push(ValidationError::AnimationTargetUnknown(target));
        }
    }
    errors
}

fn validate_element(
    element: &Element,
    fields: &BTreeMap<FieldId, FieldType>,
    errors: &mut Vec<ValidationError>,
) {
    if element.name.trim().is_empty() {
        errors.push(ValidationError::EmptyElementName(element.id));
    }
    if element.bounds.width == 0 || element.bounds.height == 0 {
        errors.push(ValidationError::ZeroElementBounds(element.id));
    }
    let needs_font = !matches!(
        element.kind,
        ElementKind::Rectangle | ElementKind::Image { .. }
    );
    match element.style.font.as_ref() {
        Some(font) => {
            if font.size_px == 0 {
                errors.push(ValidationError::ZeroFontSize(element.id));
            }
            if font.size_px > MAX_FONT_SIZE_PX {
                errors.push(ValidationError::FontSizeTooLarge {
                    element: element.id,
                    size_px: font.size_px,
                    maximum: MAX_FONT_SIZE_PX,
                });
            }
            if font.family.trim().is_empty() {
                errors.push(ValidationError::EmptyFontFamily(element.id));
            }
        }
        None if needs_font => errors.push(ValidationError::MissingFontStyle(element.id)),
        None => {}
    }
    if let Some(outline) = element.style.outline
        && (outline.width_px == 0 || outline.width_px > MAX_TEXT_OUTLINE_PX)
    {
        errors.push(ValidationError::TextOutlineWidth {
            element: element.id,
            width_px: outline.width_px,
        });
    }
    if let Some(shadow) = element.style.shadow
        && (shadow.offset_x_px.unsigned_abs() > MAX_TEXT_SHADOW_OFFSET_PX.unsigned_abs()
            || shadow.offset_y_px.unsigned_abs() > MAX_TEXT_SHADOW_OFFSET_PX.unsigned_abs())
    {
        errors.push(ValidationError::TextShadowOffset {
            element: element.id,
            offset_x_px: shadow.offset_x_px,
            offset_y_px: shadow.offset_y_px,
        });
    }
    if let Some(auto_fit) = element.style.auto_fit {
        match element.style.font.as_ref() {
            Some(font) if auto_fit.min_size_px == 0 || auto_fit.min_size_px > font.size_px => {
                errors.push(ValidationError::AutoFitMinimum {
                    element: element.id,
                    min_size_px: auto_fit.min_size_px,
                    maximum: font.size_px,
                });
            }
            Some(_) => {}
            None => errors.push(ValidationError::AutoFitWithoutFont(element.id)),
        }
    }

    match element.kind {
        ElementKind::Text { field } => require_field(
            errors,
            fields,
            element.id,
            field,
            &[FieldType::Text, FieldType::Number],
            "text or number",
        ),
        ElementKind::Image { field, .. } => require_field(
            errors,
            fields,
            element.id,
            field,
            &[FieldType::Image],
            "image",
        ),
        ElementKind::Ticker(spec) => require_field(
            errors,
            fields,
            element.id,
            spec.field,
            &[FieldType::Text, FieldType::Number],
            "text or number",
        ),
        ElementKind::Rectangle | ElementKind::Clock(_) | ElementKind::ProductionClock(_) => {}
    }
    if let Some(field) = element.color_field {
        require_field(
            errors,
            fields,
            element.id,
            field,
            &[FieldType::Color],
            "color",
        );
    }
}

fn require_field(
    errors: &mut Vec<ValidationError>,
    fields: &BTreeMap<FieldId, FieldType>,
    element: ElementId,
    field: FieldId,
    accepted: &[FieldType],
    required: &'static str,
) {
    match fields.get(&field).copied() {
        None => errors.push(ValidationError::UnknownField { element, field }),
        Some(actual) if !accepted.contains(&actual) => {
            errors.push(ValidationError::IncompatibleField {
                element,
                field,
                actual,
                required,
            });
        }
        Some(_) => {}
    }
}

fn missing_assets(
    elements: &[crate::Element],
    values: &BTreeMap<FieldId, &FieldValue>,
    assets: &AssetCatalog,
) -> (Vec<MissingFont>, Vec<MissingImage>) {
    let mut fonts = Vec::new();
    let mut images = Vec::new();
    for element in elements {
        if let Some(font) = &element.style.font
            && !font.family.is_empty()
            && !assets.has_font(&font.family)
        {
            let missing = MissingFont {
                element: element.id,
                family: font.family.clone(),
            };
            if !fonts.contains(&missing) {
                fonts.push(missing);
            }
        }
        if let ElementKind::Image { field, .. } = element.kind
            && let Some(FieldValue::Image(image)) = values.get(&field)
            && !assets.has_image(&image.asset)
        {
            let missing = MissingImage {
                field,
                asset: image.asset.clone(),
            };
            if !images.contains(&missing) {
                images.push(missing);
            }
        }
    }
    (fonts, images)
}
