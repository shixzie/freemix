//! Bounded on-disk cache for remote title images (GX-005).
//!
//! Fetched `http://` and `https://` image bytes are keyed by the SHA-256 of
//! their normalized URI and stored under the project bundle's
//! `cache/title-images` directory, so a later render or a restarted daemon
//! draws the picture without fetching it again. The cache is derived data:
//! bundle export does not copy it, reads and writes are best effort, and
//! pruning keeps at most [`MAX_ENTRIES`] files and [`MAX_BYTES`] bytes.

use std::{
    fs::{self, File, OpenOptions},
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::SystemTime,
};

use fm_persistence::ProjectStore;

use crate::MAX_TITLE_IMAGE_ENCODED_BYTES;

const DIRECTORY: &str = "cache/title-images";
/// Most cached remote images kept for one project bundle.
pub(crate) const MAX_ENTRIES: usize = 128;
/// Most bytes the cached remote images of one project bundle may hold.
pub(crate) const MAX_BYTES: u64 = 64 * 1024 * 1024;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);
const HEX: &[u8; 16] = b"0123456789abcdef";

fn cache_path(store: &ProjectStore, normalized_uri: &str) -> PathBuf {
    let digest = ring::digest::digest(&ring::digest::SHA256, normalized_uri.as_bytes());
    let mut name = String::with_capacity(68);
    for byte in digest.as_ref() {
        name.push(char::from(HEX[usize::from(byte >> 4)]));
        name.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    name.push_str(".img");
    store.root().join(DIRECTORY).join(name)
}

/// Reads `normalized_uri`'s cached bytes, or `None` when the cache misses or
/// the file is not a regular file within the title image size bound.
pub(crate) fn read(store: &ProjectStore, normalized_uri: &str) -> Option<Vec<u8>> {
    let path = cache_path(store, normalized_uri);
    let metadata = fs::metadata(&path).ok()?;
    let limit = u64::try_from(MAX_TITLE_IMAGE_ENCODED_BYTES).ok()?;
    if !metadata.is_file() || metadata.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(&path)
        .ok()?
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= MAX_TITLE_IMAGE_ENCODED_BYTES).then_some(bytes)
}

/// Stores successfully decoded `bytes` for `normalized_uri`, replacing an
/// existing entry and pruning the cache back within its bounds. Failures leave
/// the renderer's picture untouched.
pub(crate) fn write(store: &ProjectStore, normalized_uri: &str, bytes: &[u8]) {
    if bytes.len() > MAX_TITLE_IMAGE_ENCODED_BYTES {
        return;
    }
    let path = cache_path(store, normalized_uri);
    let Some(directory) = path.parent() else {
        return;
    };
    if fs::create_dir_all(directory).is_err() {
        return;
    }
    if path.try_exists().unwrap_or(false) {
        return;
    }
    let temp = directory.join(format!(
        ".cache-{}-{}.tmp",
        std::process::id(),
        TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let Ok(mut file) = OpenOptions::new().write(true).create_new(true).open(&temp) else {
        return;
    };
    if file.write_all(bytes).is_err() {
        drop(file);
        let _ = fs::remove_file(&temp);
        return;
    }
    drop(file);
    if fs::rename(&temp, &path).is_err() {
        let _ = fs::remove_file(&temp);
        if !path.try_exists().unwrap_or(false) {
            return;
        }
    }
    prune(directory);
}

fn prune(directory: &Path) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut files = Vec::new();
    let mut total = 0_u64;
    for entry in entries.flatten() {
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let length = metadata.len();
        total = total.saturating_add(length);
        files.push((modified, length, entry.path()));
    }
    let mut count = files.len();
    if count <= MAX_ENTRIES && total <= MAX_BYTES {
        return;
    }
    files.sort_by_key(|(modified, _, _)| *modified);
    for (_, length, path) in files {
        if count <= MAX_ENTRIES && total <= MAX_BYTES {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            count -= 1;
            total = total.saturating_sub(length);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pruning_keeps_only_the_newest_entries_within_the_bounds() {
        let directory = tempfile::tempdir().unwrap();
        for index in 0..(MAX_ENTRIES + 3) {
            let path = directory.path().join(format!("{index}.img"));
            fs::write(&path, [u8::try_from(index).unwrap()]).unwrap();
        }
        prune(directory.path());
        let remaining = fs::read_dir(directory.path()).unwrap().count();
        assert_eq!(remaining, MAX_ENTRIES);
    }

    #[test]
    fn cache_paths_are_sha256_keyed_under_the_project_root() {
        let directory = tempfile::tempdir().unwrap();
        let store = ProjectStore::new(directory.path().join("show.freemix")).unwrap();
        let path = cache_path(&store, "https://example.test/logo.png");
        assert!(path.starts_with(store.root().join(DIRECTORY)));
        assert_eq!(
            path.file_name().unwrap().to_str().unwrap().len(),
            64 + ".img".len()
        );
        assert_ne!(path, cache_path(&store, "https://example.test/other.png"));
    }
}
