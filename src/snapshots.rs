//! Named workspace snapshots kept as git bundles in replicated redb tables.
//!
//! A snapshot holds the exact uploaded bundle bytes together with its size and a `blake3`
//! checksum. Storing the same bytes again is idempotent; storing different bytes under the
//! same name is a conflict. The tables travel in the Raft state-machine image.

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};

use crate::journal::{JournalError, dump_table, storage};

/// Largest accepted git bundle, in bytes.
pub const MAX_BUNDLE_BYTES: usize = 512 * 1024;
const MAX_NAME_LEN: usize = 64;

const META: TableDefinition<&str, &str> = TableDefinition::new("snapshot_meta");
const BUNDLES: TableDefinition<&str, &[u8]> = TableDefinition::new("snapshot_bundles");

/// One snapshot's public metadata.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SnapshotMeta {
    pub name: String,
    pub size: usize,
    pub checksum: String,
}

/// What storing a snapshot did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PutOutcome {
    Stored(SnapshotMeta),
    Conflict,
}

/// What removing a snapshot did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoveOutcome {
    Removed(SnapshotMeta),
    Missing,
}

/// Every snapshot row as a Raft snapshot carries it.
#[derive(Serialize, Deserialize, Default)]
pub struct Image {
    pub meta: Vec<(String, String)>,
    pub bundles: Vec<(String, Vec<u8>)>,
}

fn meta_error(e: serde_json::Error) -> JournalError {
    JournalError::Storage(format!("snapshot metadata: {e}"))
}

/// Check a snapshot name: 1 to 64 ASCII letters, digits, `.`, `_` or `-`, starting with a letter
/// or digit.
pub fn validate_name(name: &str) -> Result<(), String> {
    let Some(first) = name.chars().next() else {
        return Err("snapshot name must not be empty".into());
    };
    if name.len() > MAX_NAME_LEN {
        return Err(format!(
            "snapshot name must be at most {MAX_NAME_LEN} characters"
        ));
    }
    if !first.is_ascii_alphanumeric() {
        return Err("snapshot name must start with an ASCII letter or digit".into());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(
            "snapshot name may only contain ASCII letters, digits, '.', '_' and '-'".into(),
        );
    }
    Ok(())
}

fn blank_line(bytes: &[u8]) -> Option<usize> {
    bytes.windows(2).position(|pair| pair == b"\n\n")
}

/// Check that `bytes` looks like a git bundle: a v1 or v2 header line, at least one object/ref
/// header line, a blank line and non-empty pack data, within [`MAX_BUNDLE_BYTES`].
pub fn validate_bundle(bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() {
        return Err("bundle must not be empty".into());
    }
    if bytes.len() > MAX_BUNDLE_BYTES {
        return Err(format!(
            "bundle is {} bytes; the limit is {MAX_BUNDLE_BYTES} bytes",
            bytes.len()
        ));
    }
    let Some(end) = blank_line(bytes) else {
        return Err("bundle is missing the header terminator".into());
    };
    let header = std::str::from_utf8(&bytes[..end])
        .map_err(|_| "bundle header is not valid text".to_owned())?;
    let mut lines = header.split('\n');
    let magic = lines.next().unwrap_or_default();
    if magic != "# v2 git bundle" && magic != "# v1 git bundle" {
        return Err("bundle must start with '# v2 git bundle' or '# v1 git bundle'".into());
    }
    let has_ref = lines.any(|line| {
        let mut parts = line.splitn(2, ' ');
        let oid = parts.next().unwrap_or_default();
        let reference = parts.next().unwrap_or_default();
        oid.len() == 40
            && oid
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && !reference.is_empty()
    });
    if !has_ref {
        return Err("bundle header has no object id and ref line".into());
    }
    if bytes[end + 2..].is_empty() {
        return Err("bundle has no pack data".into());
    }
    Ok(())
}

/// The lowercase hex `blake3` checksum of `bytes`.
pub fn checksum(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encode `bytes` as standard padded base64, so a bundle stays compact in JSON Raft commands.
pub fn encode_bundle(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64[((n >> 18) & 63) as usize] as char);
        out.push(B64[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn b64_value(byte: u8) -> Option<u32> {
    match byte {
        b'A'..=b'Z' => Some(u32::from(byte - b'A')),
        b'a'..=b'z' => Some(u32::from(byte - b'a') + 26),
        b'0'..=b'9' => Some(u32::from(byte - b'0') + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn padding(chunk: &[u8; 4], last: bool) -> Option<usize> {
    if chunk[2] == b'=' {
        (chunk[3] == b'=' && last).then_some(2)
    } else if chunk[3] == b'=' {
        last.then_some(1)
    } else {
        Some(0)
    }
}

/// Decode a standard padded base64 string, or `None` when it is not valid base64.
pub fn decode_bundle(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for (i, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let last = (i + 1) * 4 == bytes.len();
        let pad = padding(chunk, last)?;
        let a = b64_value(chunk[0])?;
        let b = b64_value(chunk[1])?;
        let c = if pad == 2 { 0 } else { b64_value(chunk[2])? };
        let d = if pad == 0 { b64_value(chunk[3])? } else { 0 };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((n >> 16) & 0xff) as u8);
        if pad < 2 {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if pad == 0 {
            out.push((n & 0xff) as u8);
        }
    }
    Some(out)
}

fn get_meta_in(
    txn: &redb::ReadTransaction,
    name: &str,
) -> Result<Option<SnapshotMeta>, JournalError> {
    let table = match txn.open_table(META) {
        Ok(table) => table,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(None),
        Err(e) => return Err(storage(e)),
    };
    let raw = table.get(name).map_err(storage)?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    serde_json::from_str(raw.value())
        .map(Some)
        .map_err(meta_error)
}

fn existing_outcome(
    txn: &redb::WriteTransaction,
    name: &str,
    meta: &SnapshotMeta,
    bundle: &[u8],
) -> Result<Option<PutOutcome>, JournalError> {
    let existing = {
        let table = txn.open_table(META).map_err(storage)?;
        match table.get(name).map_err(storage)? {
            Some(raw) => {
                Some(serde_json::from_str::<SnapshotMeta>(raw.value()).map_err(meta_error)?)
            }
            None => None,
        }
    };
    let Some(existing) = existing else {
        return Ok(None);
    };
    if existing.checksum != meta.checksum || existing.size != meta.size {
        return Ok(Some(PutOutcome::Conflict));
    }
    let table = txn.open_table(BUNDLES).map_err(storage)?;
    let old = table.get(name).map_err(storage)?;
    let same = old.is_some_and(|old| old.value() == bundle);
    Ok(Some(if same {
        PutOutcome::Stored(existing)
    } else {
        PutOutcome::Conflict
    }))
}

/// Store `bundle` under `name` in `txn`, idempotently for identical bytes and conflicting for
/// different bytes.
pub(crate) fn put_in(
    txn: &redb::WriteTransaction,
    name: &str,
    bundle: &[u8],
) -> Result<PutOutcome, JournalError> {
    let meta = SnapshotMeta {
        name: name.to_owned(),
        size: bundle.len(),
        checksum: checksum(bundle),
    };
    if let Some(outcome) = existing_outcome(txn, name, &meta, bundle)? {
        return Ok(outcome);
    }
    {
        let mut table = txn.open_table(BUNDLES).map_err(storage)?;
        table.insert(name, bundle).map_err(storage)?;
    }
    {
        let mut table = txn.open_table(META).map_err(storage)?;
        let text = serde_json::to_string(&meta).map_err(meta_error)?;
        table.insert(name, text.as_str()).map_err(storage)?;
    }
    Ok(PutOutcome::Stored(meta))
}

/// Remove snapshot `name` from `txn`, or `None` when absent.
pub(crate) fn remove_in(
    txn: &redb::WriteTransaction,
    name: &str,
) -> Result<Option<SnapshotMeta>, JournalError> {
    let existing = {
        let table = txn.open_table(META).map_err(storage)?;
        match table.get(name).map_err(storage)? {
            Some(raw) => {
                Some(serde_json::from_str::<SnapshotMeta>(raw.value()).map_err(meta_error)?)
            }
            None => None,
        }
    };
    let Some(meta) = existing else {
        return Ok(None);
    };
    {
        let mut table = txn.open_table(BUNDLES).map_err(storage)?;
        table.remove(name).map_err(storage)?;
    }
    {
        let mut table = txn.open_table(META).map_err(storage)?;
        table.remove(name).map_err(storage)?;
    }
    Ok(Some(meta))
}

/// Metadata of snapshot `name`, or `None` when absent.
pub fn meta(db: &Database, name: &str) -> Result<Option<SnapshotMeta>, JournalError> {
    let txn = db.begin_read().map_err(storage)?;
    get_meta_in(&txn, name)
}

/// Bundle bytes of snapshot `name`, or `None` when absent.
pub fn bundle(db: &Database, name: &str) -> Result<Option<Vec<u8>>, JournalError> {
    let txn = db.begin_read().map_err(storage)?;
    let table = match txn.open_table(BUNDLES) {
        Ok(table) => table,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(None),
        Err(e) => return Err(storage(e)),
    };
    Ok(table
        .get(name)
        .map_err(storage)?
        .map(|value| value.value().to_vec()))
}

/// Every snapshot's metadata, sorted by name.
pub fn list(db: &Database) -> Result<Vec<SnapshotMeta>, JournalError> {
    let txn = db.begin_read().map_err(storage)?;
    let rows = dump_table(&txn, META, |key, value| (key.to_owned(), value.to_owned()))?;
    let mut metas = rows
        .into_iter()
        .map(|(_, value)| serde_json::from_str::<SnapshotMeta>(&value).map_err(meta_error))
        .collect::<Result<Vec<_>, _>>()?;
    metas.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(metas)
}

/// Every snapshot table row as of `txn`.
pub(crate) fn dump_in(txn: &redb::ReadTransaction) -> Result<Image, JournalError> {
    Ok(Image {
        meta: dump_table(txn, META, |key, value| (key.to_owned(), value.to_owned()))?,
        bundles: dump_table(txn, BUNDLES, |key, value| (key.to_owned(), value.to_vec()))?,
    })
}

/// Make the snapshot tables in `txn` hold exactly `image`.
pub(crate) fn replace_in(txn: &redb::WriteTransaction, image: &Image) -> Result<(), JournalError> {
    txn.delete_table(META).map_err(storage)?;
    txn.delete_table(BUNDLES).map_err(storage)?;
    {
        let mut table = txn.open_table(META).map_err(storage)?;
        for (name, value) in &image.meta {
            table
                .insert(name.as_str(), value.as_str())
                .map_err(storage)?;
        }
    }
    {
        let mut table = txn.open_table(BUNDLES).map_err(storage)?;
        for (name, bytes) in &image.bundles {
            table
                .insert(name.as_str(), bytes.as_slice())
                .map_err(storage)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUNDLE: &[u8] =
        b"# v2 git bundle\n0123456789abcdef0123456789abcdef01234567 refs/heads/main\n\nPACKdata";
    const OTHER: &[u8] = b"# v2 git bundle\n0123456789abcdef0123456789abcdef01234567 HEAD\n\nOTHER";

    fn db() -> (crate::storage::TempDir, std::sync::Arc<Database>) {
        let dir = crate::storage::TempDir::new();
        let db = crate::storage::open(&dir.path().join("snapshots.db")).unwrap();
        (dir, db)
    }

    #[test]
    fn names_allow_only_safe_short_segments() {
        for good in ["a", "backup-1", "A.b_c9", &"x".repeat(64)] {
            assert!(validate_name(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            ".",
            "..",
            ".hidden",
            "-dash",
            "a b",
            "a/b",
            "a%b",
            "über",
            &"x".repeat(65),
        ] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn bundles_need_magic_ref_line_blank_line_and_pack() {
        assert!(validate_bundle(BUNDLE).is_ok());
        assert!(
            validate_bundle(
                b"# v1 git bundle\n0123456789abcdef0123456789abcdef01234567 HEAD\n\nPACK"
            )
            .is_ok()
        );
        for bad in [
            b"".as_slice(),
            b"# v2 git bundle\n\nPACK",
            b"# v2 git bundle\n0123456789abcdef0123456789abcdef01234567 refs/heads/main\n",
            b"# v2 git bundle\n0123456789abcdef0123456789abcdef01234567 refs/heads/main\n\n",
            b"# v2 git bundle\n0123456789abcdef0123456789abcdef0123456 refs/heads/main\n\nPACK",
            b"# v2 git bundle\nGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrst refs/heads/main\n\nPACK",
            b"# v2 git bundle\n0123456789abcdef0123456789abcdef01234567 \n\nPACK",
            b"# v3 git bundle\n0123456789abcdef0123456789abcdef01234567 HEAD\n\nPACK",
            b"# v2 git bundle\n\xff\n\nPACK",
        ] {
            assert!(
                validate_bundle(bad).is_err(),
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
        let mut at_limit = BUNDLE.to_vec();
        at_limit.resize(MAX_BUNDLE_BYTES, 0);
        assert!(validate_bundle(&at_limit).is_ok());
        at_limit.push(0);
        let err = validate_bundle(&at_limit).unwrap_err();
        assert!(err.contains("limit"), "{err}");
    }

    #[test]
    fn base64_round_trips_and_rejects_malformed_text() {
        for sample in [
            b"".as_slice(),
            b"f",
            b"fo",
            b"foo",
            b"foobar",
            b"\xfb",
            &[0u8, 1, 2, 253, 254, 255],
        ] {
            assert_eq!(
                decode_bundle(&encode_bundle(sample)).as_deref(),
                Some(sample)
            );
        }
        assert_eq!(encode_bundle(b"foobar"), "Zm9vYmFy");
        assert_eq!(encode_bundle(b"f"), "Zg==");
        assert_eq!(encode_bundle(b"fo"), "Zm8=");
        assert_eq!(decode_bundle("Zm9vYmFy").unwrap(), b"foobar");
        assert_eq!(decode_bundle("Zg==").unwrap(), b"f");
        assert_eq!(decode_bundle("Zm8=").unwrap(), b"fo");
        for bad in ["Zg", "Zg==Zg==", "Zm=8", "Z===", "!!!!", "Zg==x"] {
            assert_eq!(decode_bundle(bad), None, "{bad}");
        }
    }

    #[test]
    fn store_download_conflict_and_image_round_trip() {
        let (_dir, db) = db();
        assert_eq!(list(&db).unwrap(), vec![]);
        assert_eq!(meta(&db, "work").unwrap(), None);
        assert_eq!(bundle(&db, "work").unwrap(), None);
        assert_eq!(remove_snapshot(&db, "work"), None);

        let stored = store(&db, "work", BUNDLE);
        let expected = SnapshotMeta {
            name: "work".into(),
            size: BUNDLE.len(),
            checksum: checksum(BUNDLE),
        };
        assert_eq!(stored, PutOutcome::Stored(expected.clone()));
        assert_eq!(
            store(&db, "work", BUNDLE),
            PutOutcome::Stored(expected.clone())
        );
        assert_eq!(store(&db, "work", OTHER), PutOutcome::Conflict);
        store(&db, "alpha", BUNDLE);
        assert_eq!(meta(&db, "work").unwrap().unwrap().name, "work");
        assert_eq!(bundle(&db, "work").unwrap().unwrap(), BUNDLE);
        let listed = list(&db).unwrap();
        assert_eq!(
            listed.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
            vec!["alpha", "work"]
        );

        let image = {
            let txn = db.begin_read().unwrap();
            dump_in(&txn).unwrap()
        };
        assert_eq!(remove_snapshot(&db, "work").unwrap(), expected);
        assert_eq!(remove_snapshot(&db, "work"), None);
        assert_eq!(meta(&db, "work").unwrap(), None);
        assert_eq!(bundle(&db, "work").unwrap(), None);

        let txn = db.begin_write().unwrap();
        replace_in(&txn, &image).unwrap();
        txn.commit().unwrap();
        assert_eq!(meta(&db, "work").unwrap().unwrap().name, "work");
        assert_eq!(bundle(&db, "work").unwrap().unwrap(), BUNDLE);
    }

    fn store(db: &Database, name: &str, bytes: &[u8]) -> PutOutcome {
        let txn = db.begin_write().unwrap();
        let outcome = put_in(&txn, name, bytes).unwrap();
        if matches!(outcome, PutOutcome::Stored(_)) {
            txn.commit().unwrap();
        }
        outcome
    }

    fn remove_snapshot(db: &Database, name: &str) -> Option<SnapshotMeta> {
        let txn = db.begin_write().unwrap();
        let removed = remove_in(&txn, name).unwrap();
        if removed.is_some() {
            txn.commit().unwrap();
        }
        removed
    }
}
