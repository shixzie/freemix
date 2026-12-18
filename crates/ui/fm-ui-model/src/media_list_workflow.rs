//! Media list input form and card helpers (IN-006).
//!
//! The Add input dialog's media list form, pasted path and M3U playlist
//! expansion, item order/search/shuffle helpers, transition options, and the
//! list card's out-mark and duration presentation live here so any shell can
//! build and edit identical media list operations.

use std::path::Path;

use fm_protocol::{
    MAX_MEDIA_LIST_ITEMS, MAX_MEDIA_LIST_TRANSITION_FRAMES, MediaListItemSpec,
    MediaListOptionsSpec, MediaListStatus, MediaListTransitionKind, MediaListTransitionSpec,
};

use crate::i18n::{Arg, Locale, Msg};
use crate::input_workflow::parse_import_paths;
use crate::playback_workflow::{PlaybackRefusal, validate_media_list_items};

/// The longest path one item may name, as the wire bounds an input source.
const MAX_ITEM_PATH_BYTES: usize = 4096;

/// The Add input dialog's media list form.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // the list's four option checkboxes
pub struct MediaListDraft {
    /// One video or audio file, or `.m3u` / `.m3u8` playlist, per line.
    pub text: String,
    pub auto_next: bool,
    pub auto_first: bool,
    pub loop_list: bool,
    pub shuffle: bool,
}

impl Default for MediaListDraft {
    fn default() -> Self {
        Self {
            text: String::new(),
            auto_next: true,
            auto_first: false,
            loop_list: false,
            shuffle: false,
        }
    }
}

impl MediaListDraft {
    /// The list's items, read from the pasted lines (playlists expanded),
    /// or why they cannot be.
    ///
    /// # Errors
    ///
    /// Returns the English catalog reason the pasted lines make no valid list.
    pub fn items(&self) -> Result<Vec<MediaListItemSpec>, &'static str> {
        expand_items(&self.text, &[], &read_playlist)
    }

    /// The list's options; a shuffled list's seed follows its files.
    #[must_use]
    pub fn options(&self, items: &[MediaListItemSpec]) -> MediaListOptionsSpec {
        MediaListOptionsSpec {
            auto_next: self.auto_next,
            auto_first: self.auto_first,
            loop_list: self.loop_list,
            shuffle_seed: self.shuffle.then(|| shuffle_seed(items, 0)),
            transition: MediaListTransitionSpec::default(),
        }
    }
}

/// The label and hover text of a list transition kind.
#[must_use]
pub const fn transition_texts(kind: MediaListTransitionKind) -> (Msg, Msg) {
    match kind {
        MediaListTransitionKind::Cut => (Msg::TransitionCut, Msg::MlTransitionCutHover),
        MediaListTransitionKind::Fade => (Msg::TransitionFade, Msg::MlTransitionFadeHover),
        MediaListTransitionKind::Dip => (Msg::MlTransitionDip, Msg::MlTransitionDipHover),
        MediaListTransitionKind::Wipe => (Msg::TransitionWipe, Msg::MlTransitionWipeHover),
    }
}

/// `options` with its transition's kind or length changed; a length is
/// kept in `1..=MAX_MEDIA_LIST_TRANSITION_FRAMES`.
#[must_use]
pub fn with_transition(
    options: MediaListOptionsSpec,
    kind: MediaListTransitionKind,
    frames: u32,
) -> MediaListOptionsSpec {
    let mut next = options;
    next.transition = MediaListTransitionSpec {
        kind,
        duration_frames: frames.clamp(1, MAX_MEDIA_LIST_TRANSITION_FRAMES),
    };
    next
}

/// Reads an M3U playlist from this computer, at most its size bound.
#[must_use]
pub fn read_playlist(path: &Path) -> Option<String> {
    let metadata = std::fs::metadata(path).ok()?;
    if usize::try_from(metadata.len()).ok()? > fm_types::media_list_files::MAX_M3U_BYTES {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// Expands pasted lines into list items numbered with the smallest ids not
/// in `taken` (the list's own), in order: a media file is one item; an M3U
/// playlist (read with `read`) is each of its media entries, relative ones
/// resolved against the playlist's folder and titled by `#EXTINF`.
///
/// # Errors
///
/// The reason the lines make no list: none, too many, a line that is not a
/// media file or playlist, a playlist that cannot be read, a file that is
/// neither an absolute path nor an `asset://` URI, or a path or list text
/// beyond the wire bounds.
pub fn expand_items(
    text: &str,
    taken: &[u32],
    read: &dyn Fn(&Path) -> Option<String>,
) -> Result<Vec<MediaListItemSpec>, &'static str> {
    let mut files: Vec<(String, Option<String>)> = Vec::new();
    for line in parse_import_paths(text) {
        if fm_types::media_list_files::is_m3u_file_name(&line) {
            let path = Path::new(&line);
            let playlist = read(path).ok_or(Msg::MlReasonPlaylistUnreadable.en())?;
            let base = path.parent().unwrap_or_else(|| Path::new(""));
            for entry in fm_types::media_list_files::parse_m3u(
                &playlist,
                base,
                MAX_MEDIA_LIST_ITEMS,
                fm_protocol::MAX_MEDIA_LIST_TITLE_BYTES,
            ) {
                let file = entry.path.to_string_lossy().into_owned();
                files.push((file, entry.title));
            }
        } else if fm_types::media_list_files::is_media_list_file_name(&line) {
            files.push((line, None));
        } else {
            return Err(Msg::MlReasonNotMedia.en());
        }
    }
    if files.is_empty() {
        return Err(PlaybackRefusal::MediaListItemsEmpty.english());
    }
    if files.len() > MAX_MEDIA_LIST_ITEMS {
        return Err(PlaybackRefusal::MediaListTooManyItems.english());
    }
    if files
        .iter()
        .any(|(file, _)| file.len() > MAX_ITEM_PATH_BYTES)
    {
        return Err(Msg::LcReasonPathTooLong.en());
    }
    let items: Vec<MediaListItemSpec> = files
        .into_iter()
        .zip(free_item_ids(taken))
        .map(|((uri, title), id)| MediaListItemSpec {
            id,
            uri,
            title: title.map(|title| truncated(&title, fm_protocol::MAX_MEDIA_LIST_TITLE_BYTES)),
            mark_in: 0,
            mark_out: None,
        })
        .collect();
    validate_media_list_items(&items).map_err(PlaybackRefusal::english)?;
    Ok(items)
}

/// The item ids not in `taken`, ascending: there are always more than a
/// list can hold, since `MAX_MEDIA_LIST_ITEM_ID` far exceeds
/// `MAX_MEDIA_LIST_ITEMS`.
fn free_item_ids(taken: &[u32]) -> impl Iterator<Item = u32> + '_ {
    (1..=fm_protocol::MAX_MEDIA_LIST_ITEM_ID).filter(move |id| !taken.contains(id))
}

/// `text` cut to at most `bytes` bytes on a character boundary.
fn truncated(text: &str, bytes: usize) -> String {
    let mut end = text.len().min(bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// A shuffle seed derived from the files and a `salt`, so the same list
/// shuffles the same way and a reshuffle (another salt) another way.
#[must_use]
pub fn shuffle_seed(items: &[MediaListItemSpec], salt: u64) -> u64 {
    // FNV-1a over the files: deterministic across runs and platforms.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ salt;
    for item in items {
        for byte in item.uri.bytes().chain([0]) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

/// The display name of an item: its title, else its file name.
#[must_use]
pub fn item_name(item: &MediaListItemSpec) -> &str {
    item.title.as_deref().unwrap_or_else(|| {
        let uri = item.uri.as_str();
        uri.rsplit(['/', '\\']).next().unwrap_or(uri)
    })
}

/// The indices of the items whose name or file contains `query`, ignoring
/// case; every item for a blank query.
#[must_use]
pub fn filtered_items(items: &[MediaListItemSpec], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            query.is_empty()
                || item_name(item).to_lowercase().contains(&query)
                || item.uri.to_lowercase().contains(&query)
        })
        .map(|(index, _)| index)
        .collect()
}

/// `items` with the item at `from` moved to `to` (both list positions).
#[must_use]
pub fn moved(items: &[MediaListItemSpec], from: usize, to: usize) -> Vec<MediaListItemSpec> {
    let mut items = items.to_vec();
    if from < items.len() && to < items.len() {
        let item = items.remove(from);
        items.insert(to, item);
    }
    items
}

/// A list duration as `HH:MM:SS`, rounded to the nearest second.
#[must_use]
pub fn list_duration(micros: u64) -> String {
    let seconds = micros.saturating_add(500_000) / 1_000_000;
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3_600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// The header's total and its hover: how long the list plays once through
/// its marks, "at least" while some items' lengths are unknown.
#[must_use]
pub fn total_text(l: Locale, list: &MediaListStatus) -> (String, String) {
    let (micros, complete) = list.total_micros();
    let duration = list_duration(micros);
    if complete {
        (
            l.format(Msg::MlTotal, &[("duration", Arg::Str(&duration))]),
            l.text(Msg::MlTotalHover).to_owned(),
        )
    } else {
        let unknown = list
            .lengths
            .iter()
            .filter(|length| length.is_none())
            .count()
            + list.items.len().saturating_sub(list.lengths.len());
        (
            l.format(Msg::MlTotalPartial, &[("duration", Arg::Str(&duration))]),
            l.format(Msg::MlTotalPartialHover, &[("count", Arg::from(unknown))]),
        )
    }
}

/// The out mark of an edit to the shown out field: the file's length
/// shown for an unmarked item, left as it is, is still no mark.
#[must_use]
pub fn shown_mark_out(
    marked: Option<u64>,
    file_end: Option<u64>,
    mark_in: u64,
    shown: u64,
) -> Option<u64> {
    if marked.is_none() && Some(shown) == file_end {
        None
    } else {
        edited_mark_out(mark_in, shown)
    }
}

/// The out mark of an edit: none for zero (play to the file's end), else
/// at least one frame past the in mark. A typed in mark as large as
/// `u64::MAX` saturates rather than overflowing.
#[must_use]
pub fn edited_mark_out(mark_in: u64, mark_out: u64) -> Option<u64> {
    (mark_out > 0).then_some(mark_out.max(mark_in.saturating_add(1)))
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::{MediaListItemLength, WireInputId};
    use fm_types::{FrameRate, InputId};

    use super::*;
    use crate::i18n::Language;

    fn none(_: &Path) -> Option<String> {
        None
    }

    fn item(id: u32, uri: &str) -> MediaListItemSpec {
        MediaListItemSpec {
            id,
            uri: uri.to_owned(),
            title: None,
            mark_in: 0,
            mark_out: None,
        }
    }

    fn length(frames: u64, rate: (u32, u32)) -> MediaListItemLength {
        MediaListItemLength {
            frames,
            rate: FrameRate::new(rate.0, rate.1).unwrap(),
        }
    }

    #[test]
    fn an_unmarked_out_shows_the_file_length_without_marking_it() {
        // Unmarked, the shown file length is no mark; a change is one.
        assert_eq!(shown_mark_out(None, Some(600), 0, 600), None);
        assert_eq!(shown_mark_out(None, Some(600), 0, 450), Some(450));
        assert_eq!(shown_mark_out(None, None, 0, 0), None);
        // A marked item keeps a mark at the file's length.
        assert_eq!(shown_mark_out(Some(450), Some(600), 0, 600), Some(600));
        assert_eq!(shown_mark_out(Some(450), Some(600), 0, 0), None);
    }

    #[test]
    fn an_out_mark_follows_the_in_mark_without_overflowing() {
        assert_eq!(edited_mark_out(10, 0), None);
        assert_eq!(edited_mark_out(10, 5), Some(11));
        assert_eq!(edited_mark_out(10, 50), Some(50));
        assert_eq!(edited_mark_out(u64::MAX, 7), Some(u64::MAX));
    }

    #[test]
    fn pasted_files_and_playlists_expand_into_numbered_items() {
        let playlist = |path: &Path| {
            (path == Path::new("/shows/walk-in.m3u")).then(|| {
                "#EXTM3U\n#EXTINF:12,Opener\nclips/opener.mov\nnotes.txt\n/abs/bed.wav\n".to_owned()
            })
        };
        let items = expand_items(
            "/media/a.mp4\n\"/shows/walk-in.m3u\"\n\n/media/a.mp4\n",
            &[1, 2, 3, 4, 6],
            &playlist,
        )
        .unwrap();
        let summary: Vec<(u32, &str, Option<&str>)> = items
            .iter()
            .map(|item| (item.id, item.uri.as_str(), item.title.as_deref()))
            .collect();
        // A relative playlist entry joins the playlist's directory with the
        // platform's separator.
        let opener = Path::new("/shows").join("clips/opener.mov");
        assert_eq!(
            summary,
            [
                (5, "/media/a.mp4", None),
                (7, opener.to_str().unwrap(), Some("Opener")),
                (8, "/abs/bed.wav", None),
            ]
        );
        // A list whose ids reached the bound still takes new items.
        let ids: Vec<u32> = expand_items(
            "/m/a.mov\n/m/b.mov",
            &[fm_protocol::MAX_MEDIA_LIST_ITEM_ID, 2],
            &none,
        )
        .unwrap()
        .iter()
        .map(|item| item.id)
        .collect();
        assert_eq!(ids, [1, 3]);
        assert_eq!(expand_items("", &[], &none), Err(Msg::MlReasonNoItems.en()));
        assert_eq!(
            expand_items("/media/notes.txt", &[], &none),
            Err(Msg::MlReasonNotMedia.en())
        );
        assert_eq!(
            expand_items("/media/a.mp4\nclips/b.mp4", &[], &none),
            Err(Msg::MlReasonPathInvalid.en())
        );
        assert_eq!(
            expand_items("asset://media/a.mp4\nC:\\clips\\b.mov", &[], &none)
                .map(|items| items.len()),
            Ok(2)
        );
        assert_eq!(
            expand_items("/media/gone.m3u8", &[], &none),
            Err(Msg::MlReasonPlaylistUnreadable.en())
        );
        let many = (0..=MAX_MEDIA_LIST_ITEMS).fold(String::new(), |mut text, index| {
            use core::fmt::Write as _;
            let _ = writeln!(text, "/m/{index}.mp4");
            text
        });
        assert_eq!(
            expand_items(&many, &[], &none),
            Err(Msg::MlReasonTooManyItems.en())
        );
    }

    #[test]
    fn search_reorder_and_shuffle_seeds_are_pure() {
        let items = expand_items("/m/Opener.mov\n/m/bed.wav\n/m/closer.mkv", &[], &none).unwrap();
        assert_eq!(filtered_items(&items, "  OPEN "), [0]);
        assert_eq!(filtered_items(&items, "/m/"), [0, 1, 2]);
        assert_eq!(filtered_items(&items, ""), [0, 1, 2]);
        assert_eq!(filtered_items(&items, "zzz"), Vec::<usize>::new());
        let ids =
            |items: &[MediaListItemSpec]| items.iter().map(|item| item.id).collect::<Vec<_>>();
        assert_eq!(ids(&moved(&items, 0, 2)), [2, 3, 1]);
        assert_eq!(ids(&moved(&items, 2, 0)), [3, 1, 2]);
        assert_eq!(ids(&moved(&items, 5, 0)), [1, 2, 3]);
        assert_eq!(shuffle_seed(&items, 0), shuffle_seed(&items, 0));
        assert_ne!(shuffle_seed(&items, 0), shuffle_seed(&items, 1));
        assert_eq!(item_name(&items[1]), "bed.wav");
        let draft = MediaListDraft {
            text: "/m/a.mov".into(),
            shuffle: true,
            ..MediaListDraft::default()
        };
        let items = draft.items().unwrap();
        let options = draft.options(&items);
        assert!(options.auto_next && !options.loop_list);
        assert_eq!(options.shuffle_seed, Some(shuffle_seed(&items, 0)));
        assert_eq!(
            transition_texts(MediaListTransitionKind::Dip),
            (Msg::MlTransitionDip, Msg::MlTransitionDipHover)
        );
    }

    #[test]
    fn a_transition_keeps_its_length_in_the_wire_bounds() {
        let options = with_transition(
            MediaListOptionsSpec::default(),
            MediaListTransitionKind::Fade,
            0,
        );
        assert_eq!(options.transition.kind, MediaListTransitionKind::Fade);
        assert_eq!(options.transition.duration_frames, 1);
        let options = with_transition(
            options,
            MediaListTransitionKind::Wipe,
            MAX_MEDIA_LIST_TRANSITION_FRAMES + 100,
        );
        assert_eq!(options.transition.kind, MediaListTransitionKind::Wipe);
        assert_eq!(
            options.transition.duration_frames,
            MAX_MEDIA_LIST_TRANSITION_FRAMES
        );
    }

    #[test]
    fn the_list_total_reads_in_both_languages() {
        assert_eq!(list_duration(0), "00:00:00");
        assert_eq!(list_duration(499_999), "00:00:00");
        assert_eq!(list_duration(500_000), "00:00:01");
        assert_eq!(list_duration(3_725_400_000), "01:02:05");
        let spanish = Locale::new(Language::Spanish);
        let mut list = MediaListStatus {
            input: WireInputId::from_domain(InputId::new(NonZeroU128::new(4).unwrap())),
            items: vec![
                item(1, "/m/a.mov"),
                item(2, "/m/b.mov"),
                item(3, "/m/c.mov"),
            ],
            options: MediaListOptionsSpec::default(),
            active: 1,
            cycle: 0,
            order: vec![1, 2, 3],
            position: 0,
            // 10 s at 25 fps and 1500 frames at 29.97 (50.05 s); the bed is
            // not measured yet.
            lengths: vec![
                Some(length(250, (25, 1))),
                Some(length(1_500, (30_000, 1_001))),
                None,
            ],
        };
        let (total, hover) = total_text(Locale::ENGLISH, &list);
        assert_eq!(total, "At least 00:01:00");
        assert!(
            hover.contains("one item's file has not been measured"),
            "{hover}"
        );
        let (total, hover) = total_text(spanish, &list);
        assert_eq!(total, "Al menos 00:01:00");
        assert!(hover.contains("el archivo de un elemento"), "{hover}");
        list.lengths[0] = None;
        let (_, hover) = total_text(Locale::ENGLISH, &list);
        assert!(hover.contains("2 items' files"), "{hover}");
        // Every length known: the total, with the marks applied.
        list.lengths = vec![
            Some(length(250, (25, 1))),
            Some(length(1_500, (30_000, 1_001))),
            Some(length(750, (25, 1))),
        ];
        list.items[2].mark_in = 150;
        list.items[2].mark_out = Some(400);
        let (total, hover) = total_text(Locale::ENGLISH, &list);
        assert_eq!(total, "Total 00:01:10");
        assert_eq!(hover, Msg::MlTotalHover.en());
        assert_eq!(total_text(spanish, &list).0, "Total 00:01:10");
    }
}
