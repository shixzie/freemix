//! Bundled IANA `TZif` fallback database for hosts without zoneinfo files.
//!
//! The pack is sorted by zone name and starts with the ASCII magic
//! `FMZONE1\0` and a big-endian `u32` zone count. Each entry is
//! `u16 name length`, UTF-8 name, `u32 data length`, and the raw `TZif`
//! bytes. It is built from IANA tzdata 2026f (`+VERSION` on the build host)
//! and contains every canonical and alias zone, excluding non-TZif tables
//! and the `right/`/`posix/` duplicates.

use fm_clock::production::{TzifError, TzifZone};

const PACK: &[u8] = include_bytes!("../data/zoneinfo.bin");
const MAGIC: &[u8; 8] = b"FMZONE1\0";

/// Number of zones in the bundled fallback database.
#[must_use]
pub(crate) fn count() -> usize {
    u32::from_be_bytes(
        PACK.get(8..12)
            .and_then(|bytes| bytes.try_into().ok())
            .unwrap_or([0; 4]),
    ) as usize
}

/// Loads `name` from the bundled fallback database, or `None` when the zone
/// is not bundled or the pack is malformed.
pub(crate) fn load(name: &str) -> Option<Result<TzifZone, TzifError>> {
    bytes(name).map(TzifZone::from_bytes)
}

/// Returns the raw `TZif` bytes of `name` in the bundled database.
pub(crate) fn bytes(name: &str) -> Option<&'static [u8]> {
    if PACK.get(..MAGIC.len())? != MAGIC {
        return None;
    }
    let count = usize::try_from(u32::from_be_bytes(
        PACK.get(MAGIC.len()..MAGIC.len() + 4)?.try_into().ok()?,
    ))
    .ok()?;
    let mut cursor = MAGIC.len() + 4;
    for _ in 0..count {
        let name_len = usize::from(u16::from_be_bytes(
            PACK.get(cursor..cursor + 2)?.try_into().ok()?,
        ));
        cursor += 2;
        let zone_name = PACK.get(cursor..cursor.checked_add(name_len)?)?;
        cursor += name_len;
        let data_len = usize::try_from(u32::from_be_bytes(
            PACK.get(cursor..cursor + 4)?.try_into().ok()?,
        ))
        .ok()?;
        cursor += 4;
        let data = PACK.get(cursor..cursor.checked_add(data_len)?)?;
        cursor += data_len;
        if zone_name == name.as_bytes() {
            return Some(data);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_pack_holds_the_iana_zones_and_parses() {
        assert_eq!(count(), 598);
        for name in [
            "UTC",
            "Etc/UTC",
            "America/New_York",
            "Europe/London",
            "Asia/Tokyo",
            "Australia/Sydney",
            "Etc/GMT+5",
        ] {
            let zone = load(name)
                .unwrap_or_else(|| panic!("{name} is bundled"))
                .unwrap();
            assert!(zone.offset_at(1_690_000_000).is_some(), "{name}");
        }
        assert!(bytes("America/Not_A_Zone").is_none());
        assert!(load("America/Not_A_Zone").is_none());
    }
}
