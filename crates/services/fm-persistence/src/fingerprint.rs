//! Persisted media-asset size and SHA-256 metadata for relink matching (RC-012).

use std::{collections::BTreeMap, fmt::Write as _, fs, io, path::PathBuf};

use crate::{
    ProjectStore, StoreError, StoredProject,
    digest::{ContentDigest, digest_file, digest_folder},
    fsutil,
    media::{folder_pictures, media_is_folder, media_uri},
};

const CONTRACT_HEADER: &str = "freemix-asset-fingerprints 1";
const FILE_NAME: &str = ".asset-fingerprints";

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct AssetFingerprint {
    pub(crate) size: u64,
    pub(crate) digest: ContentDigest,
}

fn fingerprint_path(store: &ProjectStore) -> PathBuf {
    store.root().join(FILE_NAME)
}

/// Loads persisted fingerprints, treating an absent or malformed sidecar as
/// empty so it is rewritten from current assets on the next save.
pub(crate) fn load_fingerprints(
    store: &ProjectStore,
) -> Result<BTreeMap<String, AssetFingerprint>, StoreError> {
    let bytes = match fs::read(fingerprint_path(store)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(StoreError::Io(error)),
    };
    let Ok(document) = String::from_utf8(bytes) else {
        return Ok(BTreeMap::new());
    };
    Ok(parse_fingerprints(&document).unwrap_or_default())
}

/// Adds fingerprints for every media input URI resolved in this bundle,
/// retaining already-recorded values because bundle asset keys are immutable.
/// Writes or removes the hidden sidecar atomically.
pub(crate) fn refresh_fingerprints(
    store: &ProjectStore,
    stored: &StoredProject,
) -> Result<(), StoreError> {
    let existing = load_fingerprints(store)?;
    let mut fingerprints = BTreeMap::new();
    for input in stored.project().inputs() {
        let Some(uri) = media_uri(stored, input.id) else {
            continue;
        };
        if fingerprints.contains_key(uri) {
            continue;
        }
        let fingerprint = if let Some(recorded) = existing.get(uri) {
            Some(*recorded)
        } else {
            compute_fingerprint(store, stored, input.id, uri)?
        };
        if let Some(fingerprint) = fingerprint {
            fingerprints.insert(uri.to_owned(), fingerprint);
        }
    }
    let path = fingerprint_path(store);
    if fingerprints.is_empty() {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(StoreError::Io(error)),
        }
        return Ok(());
    }
    let document = encode_fingerprints(&fingerprints);
    fsutil::write_atomically(&path, document.as_bytes()).map_err(StoreError::Io)
}

fn compute_fingerprint(
    store: &ProjectStore,
    stored: &StoredProject,
    input: fm_types::InputId,
    uri: &str,
) -> Result<Option<AssetFingerprint>, StoreError> {
    if media_is_folder(stored, input) {
        let Ok(path) = store.resolve_asset_folder(uri) else {
            return Ok(None);
        };
        let pictures = folder_pictures(&path).map_err(StoreError::Io)?;
        if pictures.is_empty() {
            return Ok(None);
        }
        let size = pictures.iter().map(|(_, bytes)| *bytes).sum();
        let digest = digest_folder(&path, &pictures).map_err(StoreError::Io)?;
        return Ok(Some(AssetFingerprint { size, digest }));
    }
    let Ok(path) = store.resolve_asset_uri(uri) else {
        return Ok(None);
    };
    let size = fs::metadata(&path).map_err(StoreError::Io)?.len();
    let digest = digest_file(&path).map_err(StoreError::Io)?;
    Ok(Some(AssetFingerprint { size, digest }))
}

fn encode_fingerprints(fingerprints: &BTreeMap<String, AssetFingerprint>) -> String {
    let mut output = String::from(CONTRACT_HEADER);
    output.push('\n');
    let _ = writeln!(output, "count {}", fingerprints.len());
    for (uri, fingerprint) in fingerprints {
        let _ = writeln!(
            output,
            "entry {} {} {uri}",
            fingerprint.size, fingerprint.digest
        );
    }
    output
}

fn parse_fingerprints(document: &str) -> Option<BTreeMap<String, AssetFingerprint>> {
    let mut lines = document.lines();
    if lines.next()? != CONTRACT_HEADER {
        return None;
    }
    let count_line = lines.next()?;
    let count = count_line.strip_prefix("count ")?.parse::<usize>().ok()?;
    let mut fingerprints = BTreeMap::new();
    for _ in 0..count {
        let line = lines.next()?;
        let rest = line.strip_prefix("entry ")?;
        let (size, rest) = rest.split_once(' ')?;
        let size = size.parse::<u64>().ok()?;
        let (digest, uri) = rest.split_once(' ')?;
        if uri.is_empty() {
            return None;
        }
        let digest = ContentDigest::from_hex(digest)?;
        if fingerprints
            .insert(uri.to_owned(), AssetFingerprint { size, digest })
            .is_some()
        {
            return None;
        }
    }
    if lines.next().is_some() {
        return None;
    }
    let canonical = encode_fingerprints(&fingerprints);
    (canonical == document).then_some(fingerprints)
}
