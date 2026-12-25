//! On-disk form of the content index.
//!
//! Rebuilding from scratch at every launch means re-reading every document and
//! re-extracting every PDF; on a real Documents folder that is seconds of disk
//! work for text that did not change. The cache keeps the extracted text and
//! the file's `(size, mtime)` stamp, so a refresh only re-reads what actually
//! moved.
//!
//! # Format
//!
//! ```text
//! "FLNTCNT2"            8 bytes
//! doc_count             u32
//! per doc:
//!   path_len            u32
//!   path                UTF-8 bytes
//!   size                u64
//!   modified            i64 (unix seconds)
//!   text_len            u32
//!   text                UTF-8 bytes
//! ```
//!
//! Deliberately not JSON: this is document text, and base64/escaping would
//! double the size for no benefit. The magic and the length prefixes mean a
//! truncated or foreign file is rejected instead of half-loaded.
//!
//! # Privacy
//!
//! The file is the content of the user's documents. It is written 0600 and
//! replaced atomically; a partial index is never left behind.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::Doc;

/// Bumped when the layout changes incompatibly.
const MAGIC: &[u8; 8] = b"FLNTCNT2";
/// A ceiling for a corrupt file, so loading cannot allocate without bound.
const MAX_LOAD_BYTES: u64 = 64 * 1024 * 1024;
const MAX_LOAD_DOCS: u32 = 50_000;

pub fn save(path: &Path, docs: &[Doc]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }

    let mut buffer = Vec::with_capacity(64 * 1024);
    buffer.extend_from_slice(MAGIC);
    buffer.extend_from_slice(&(docs.len() as u32).to_le_bytes());
    for doc in docs {
        let path = doc.path.to_string_lossy();
        buffer.extend_from_slice(&(path.len() as u32).to_le_bytes());
        buffer.extend_from_slice(path.as_bytes());
        buffer.extend_from_slice(&doc.size.to_le_bytes());
        buffer.extend_from_slice(&doc.modified.to_le_bytes());
        buffer.extend_from_slice(&(doc.text.len() as u32).to_le_bytes());
        buffer.extend_from_slice(doc.text.as_bytes());
    }

    let temporary = path.with_extension("bin.tmp");
    fs::write(&temporary, &buffer)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&temporary, path)
}

/// Read a cache written by [`save`]. Anything unrecognisable is `None`: a
/// stale index is rebuilt, not trusted.
pub fn load(path: &Path) -> Option<Vec<Doc>> {
    let metadata = fs::metadata(path).ok()?;
    if metadata.len() > MAX_LOAD_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let mut reader = bytes.as_slice();

    let mut magic = [0u8; 8];
    reader.read_exact(&mut magic).ok()?;
    if &magic != MAGIC {
        return None;
    }
    let count = read_u32(&mut reader)?;
    if count > MAX_LOAD_DOCS {
        return None;
    }

    let mut docs = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let path_len = read_u32(&mut reader)? as usize;
        if path_len > 8192 {
            return None;
        }
        let path = take(&mut reader, path_len)?;
        let path = PathBuf::from(String::from_utf8(path.to_vec()).ok()?);
        let size = read_u64(&mut reader)?;
        let modified = read_i64(&mut reader)?;
        let text_len = read_u32(&mut reader)? as usize;
        if text_len > MAX_LOAD_BYTES as usize {
            return None;
        }
        let text = take(&mut reader, text_len)?;
        let text = String::from_utf8(text.to_vec()).ok()?;
        docs.push(Doc::new(path, size, modified, text));
    }
    Some(docs)
}

fn read_u32(reader: &mut &[u8]) -> Option<u32> {
    let bytes = take(reader, 4)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

fn read_u64(reader: &mut &[u8]) -> Option<u64> {
    let bytes = take(reader, 8)?;
    Some(u64::from_le_bytes(bytes.try_into().ok()?))
}

fn read_i64(reader: &mut &[u8]) -> Option<i64> {
    let bytes = take(reader, 8)?;
    Some(i64::from_le_bytes(bytes.try_into().ok()?))
}

fn take<'a>(reader: &mut &'a [u8], length: usize) -> Option<&'a [u8]> {
    if reader.len() < length {
        return None;
    }
    let (head, tail) = reader.split_at(length);
    *reader = tail;
    Some(head)
}

/// Write `docs` to `path`, best effort. Used where a failed cache write must
/// not take the indexer down.
pub fn save_quietly(path: &Path, docs: &[Doc]) {
    if let Err(error) = save(path, docs) {
        tracing::warn!(target: "flint::content", %error, "could not save the content index");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("flint-content-store-{}-{name}", std::process::id()))
    }

    fn doc(path: &str, size: u64, modified: i64, text: &str) -> Doc {
        Doc::new(PathBuf::from(path), size, modified, text.to_string())
    }

    #[test]
    fn a_round_trip_keeps_the_text() {
        let path = temp("roundtrip.bin");
        let _ = fs::remove_file(&path);
        let docs = vec![
            doc("/Users/me/a.md", 12, 1_700_000_000, "hello world"),
            doc("/Users/me/微信.md", 7, 1_700_000_001, "内容"),
        ];
        save(&path, &docs).unwrap();
        let loaded = load(&path).expect("a cache it just wrote");
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].text, "hello world");
        assert_eq!(loaded[1].path, PathBuf::from("/Users/me/微信.md"));
        assert_eq!(loaded[1].size, 7);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn a_foreign_or_truncated_file_is_refused() {
        let path = temp("truncated.bin");
        fs::write(&path, b"not an index").unwrap();
        assert!(load(&path).is_none());

        let docs = vec![doc("/a", 1, 1, "text")];
        save(&path, &docs).unwrap();
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, &bytes[..bytes.len() - 2]).unwrap();
        assert!(load(&path).is_none(), "a cut-off file must not half-load");
        let _ = fs::remove_file(&path);
    }

    #[cfg(unix)]
    #[test]
    fn the_cache_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let path = temp("private.bin");
        let _ = fs::remove_file(&path);
        save(&path, &[doc("/a", 1, 1, "text")]).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = fs::remove_file(&path);
    }
}
