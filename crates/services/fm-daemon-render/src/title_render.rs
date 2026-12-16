//! Title input rendering for the monitor tap, exact title previews, and
//! native live title sources.
//!
//! The renderer lives in `fm-title-render`, shared with `freemix-cli`'s
//! `title-render-frame`, so the daemon and the CLI load templates, fonts,
//! and image assets and draw production clocks the same way. `native-media`
//! builds enable its `images` feature (PNG and JPEG decoding through
//! `fm-codec-image`); other builds draw every image element as the
//! reference renderer's placeholder.

pub use fm_title_render::LoadedTitleTemplate;
#[cfg(feature = "native-media")]
pub use fm_title_render::unpremultiply;
pub use fm_title_render::{
    TitleAssets, TitleKey, TitleTime, crawl_of_project, field_value, flatten_over_black,
    model_field_value, render_title_at, render_title_at_with_clocks,
    render_title_at_with_clocks_and_crawl, render_title_preview, render_title_preview_with_crawl,
    title_key, title_key_with_crawl, title_of_input,
};
