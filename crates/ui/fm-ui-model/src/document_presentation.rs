//! Document input presentation and page requests (IN-014).
//!
//! Document cards word their state chip, request page notes/thumbnails at
//! most once per document state, and compute the thumbnail strip around the
//! current page. Those pure helpers live here so any shell renders and asks
//! for documents identically.

use std::collections::{BTreeMap, BTreeSet};

use fm_protocol::{DocumentState, PagedPageAnswer, PagedPageKey, PagedPageRequest, PagedStatus};

use crate::health_presentation::HealthTone;
use crate::i18n::Msg;
use crate::playback_workflow::PlaybackRefusal;
use crate::switching::Refusal;

/// Thumbnails in the strip: the current page and up to this many on each
/// side.
pub const THUMBNAIL_REACH: u32 = 3;

/// Why one document input's pages cannot be turned, if they cannot: the
/// session's transition refusal (checked by the caller), then a page count
/// not known yet.
#[must_use]
pub fn document_navigation_block(
    transition_refusal: Option<Refusal>,
    status: &PagedStatus,
) -> Option<&'static str> {
    if let Some(refusal) = transition_refusal {
        return Some(PlaybackRefusal::Session(refusal).english());
    }
    (status.count == 0).then_some(PlaybackRefusal::PagesUnknown.english())
}

/// The pages of the thumbnail strip around `page` in a document of
/// `count` pages, ascending.
#[must_use]
pub fn strip_pages(page: u32, count: u32) -> std::ops::Range<u32> {
    if count == 0 {
        return 0..0;
    }
    let page = page.min(count - 1);
    let first = page.saturating_sub(THUMBNAIL_REACH);
    let end = page
        .saturating_add(THUMBNAIL_REACH)
        .saturating_add(1)
        .min(count);
    first..end
}

/// The `paged_page_request`s a card showing `status` still needs: the
/// current page's notes and the strip's thumbnails that have no answer
/// (an `Unavailable` answer counts as none while the document is ready)
/// and were not already asked for in this document state. Marks them
/// asked in `asked`.
#[must_use]
pub fn wanted_page_requests(
    paged_pages: &BTreeMap<PagedPageKey, PagedPageAnswer>,
    status: &PagedStatus,
    asked: &mut BTreeSet<(PagedPageKey, DocumentState)>,
) -> Vec<PagedPageRequest> {
    let mut keys = Vec::new();
    if status.count > 0 {
        keys.push(PagedPageKey {
            input: status.input,
            page: status.page,
            thumbnail: false,
        });
        if status.state == DocumentState::Ready {
            keys.extend(
                strip_pages(status.page, status.count).map(|page| PagedPageKey {
                    input: status.input,
                    page,
                    thumbnail: true,
                }),
            );
        }
    }
    keys.into_iter()
        .filter(|key| match paged_pages.get(key) {
            None | Some(PagedPageAnswer::Unavailable) => asked.insert((*key, status.state)),
            Some(_) => false,
        })
        .map(|key| PagedPageRequest {
            request_id: format!(
                "studio-page-{}-{}-{}",
                key.input,
                key.page,
                if key.thumbnail { "thumbnail" } else { "notes" }
            ),
            input: key.input,
            page: key.page,
            thumbnail: key.thumbnail,
        })
        .collect()
}

/// The document state's chip label and tone.
#[must_use]
pub const fn state_chip(state: DocumentState) -> (Msg, HealthTone) {
    match state {
        DocumentState::Loading => (Msg::DocStateLoading, HealthTone::Pending),
        DocumentState::Converting => (Msg::DocStateConverting, HealthTone::Pending),
        DocumentState::Ready => (Msg::StingerReady, HealthTone::Ready),
        DocumentState::Unavailable => (Msg::StreamUnavailable, HealthTone::Fault),
        DocumentState::Failed => (Msg::ConnFailed, HealthTone::Fault),
    }
}

/// `text` with its first letter in upper case.
#[must_use]
pub fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::{PagedKind, WireInputId};
    use fm_types::InputId;

    use super::*;
    use crate::i18n::{Language, Locale};

    fn status(page: u32, count: u32, state: DocumentState) -> PagedStatus {
        PagedStatus {
            input: WireInputId::from_domain(InputId::new(NonZeroU128::new(4).unwrap())),
            kind: PagedKind::Document,
            page,
            count,
            state,
            title: None,
            message: None,
        }
    }

    #[test]
    fn the_strip_centres_on_the_page_and_stays_inside_the_document() {
        assert_eq!(strip_pages(0, 0), 0..0);
        assert_eq!(strip_pages(0, 2), 0..2);
        assert_eq!(strip_pages(5, 20), 2..9);
        assert_eq!(strip_pages(19, 20), 16..20);
        assert_eq!(strip_pages(40, 20), 16..20);
    }

    #[test]
    fn navigation_waits_for_the_session_and_the_page_count() {
        let ready = status(0, 3, DocumentState::Ready);
        assert_eq!(
            document_navigation_block(Some(Refusal::NotReady), &ready),
            Some(PlaybackRefusal::Session(Refusal::NotReady).english())
        );
        assert_eq!(document_navigation_block(None, &ready), None);
        assert_eq!(
            document_navigation_block(None, &status(0, 0, DocumentState::Loading)),
            Some(PlaybackRefusal::PagesUnknown.english())
        );
    }

    #[test]
    fn pages_are_asked_for_once_per_document_state() {
        let mut pages = BTreeMap::new();
        let mut asked = BTreeSet::new();
        let unavailable = status(1, 10, DocumentState::Unavailable);
        let first = wanted_page_requests(&pages, &unavailable, &mut asked);
        assert_eq!(first.len(), 1);
        assert!(!first[0].thumbnail);
        assert_eq!(first[0].page, 1);
        assert_eq!(
            wanted_page_requests(&pages, &unavailable, &mut asked).len(),
            0
        );
        pages.insert(
            PagedPageKey {
                input: unavailable.input,
                page: 1,
                thumbnail: false,
            },
            PagedPageAnswer::Unavailable,
        );
        let ready = status(1, 10, DocumentState::Ready);
        let second = wanted_page_requests(&pages, &ready, &mut asked);
        assert_eq!(second.iter().filter(|request| request.thumbnail).count(), 5);
        assert_eq!(
            second.iter().filter(|request| !request.thumbnail).count(),
            1
        );
        for request in &second {
            pages.insert(
                PagedPageKey {
                    input: request.input,
                    page: request.page,
                    thumbnail: request.thumbnail,
                },
                PagedPageAnswer::Notes(String::new()),
            );
        }
        asked.clear();
        assert_eq!(wanted_page_requests(&pages, &ready, &mut asked).len(), 0);
        assert_eq!(
            wanted_page_requests(&pages, &status(0, 0, DocumentState::Loading), &mut asked).len(),
            0
        );
    }

    #[test]
    fn state_chips_and_sentences_are_localized() {
        assert_eq!(
            state_chip(DocumentState::Loading),
            (Msg::DocStateLoading, HealthTone::Pending)
        );
        assert_eq!(
            state_chip(DocumentState::Converting),
            (Msg::DocStateConverting, HealthTone::Pending)
        );
        assert_eq!(
            state_chip(DocumentState::Ready),
            (Msg::StingerReady, HealthTone::Ready)
        );
        assert_eq!(
            state_chip(DocumentState::Unavailable),
            (Msg::StreamUnavailable, HealthTone::Fault)
        );
        assert_eq!(
            state_chip(DocumentState::Failed),
            (Msg::ConnFailed, HealthTone::Fault)
        );
        assert_eq!(sentence("hello world"), "Hello world");
        assert_eq!(sentence(""), "");
        let spanish = Locale::new(Language::Spanish);
        assert_eq!(
            spanish.text(state_chip(DocumentState::Ready).0),
            spanish.text(Msg::StingerReady)
        );
    }
}
