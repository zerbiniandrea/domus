//! Content + mode hashing.

use std::fmt::{self, Write as _};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Permission bits (including setuid/setgid/sticky) kept from a file's mode.
pub(crate) const MODE_MASK: u32 = 0o7777;

/// A file hash in its serialized form, `sha256:<hex>`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FileHash(String);

impl FileHash {
    /// The `sha256:<hex>` string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for FileHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A regular file's content and permission bits.
#[derive(Clone, PartialEq, Eq)]
pub struct FileContent {
    /// The raw bytes.
    pub data: Vec<u8>,
    /// Permission bits (`mode & 0o7777`).
    pub mode: u32,
}

impl fmt::Debug for FileContent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileContent")
            .field("len", &self.data.len())
            .field("mode", &format_args!("{:o}", self.mode))
            .finish()
    }
}

impl FileContent {
    /// Builds a content record; file-type bits in `mode` are dropped.
    pub fn new(data: Vec<u8>, mode: u32) -> Self {
        Self {
            data,
            mode: mode & MODE_MASK,
        }
    }

    /// `sha256` over the content followed by the mode as 4 big-endian bytes.
    pub fn hash(&self) -> FileHash {
        let mut hasher = Sha256::new();
        hasher.update(&self.data);
        hasher.update((self.mode & MODE_MASK).to_be_bytes());
        let digest = hasher.finalize();
        let mut out = String::with_capacity(7 + 2 * digest.len());
        out.push_str("sha256:");
        for byte in &digest {
            // Writing to a String cannot fail.
            let _ = write!(out, "{byte:02x}");
        }
        FileHash(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_value_and_format() {
        let h = FileContent::new(b"hello world".to_vec(), 0o100_644).hash();
        assert!(h.as_str().starts_with("sha256:"));
        assert_eq!(h.as_str().len(), 7 + 64);
        // Stable across runs: pin it.
        let mut hasher = Sha256::new();
        hasher.update(b"hello world");
        hasher.update(0o644_u32.to_be_bytes());
        let mut expected = String::new();
        for b in hasher.finalize() {
            write!(expected, "{b:02x}").unwrap();
        }
        assert_eq!(h.as_str(), format!("sha256:{expected}"));
    }

    #[test]
    fn mode_matters_type_bits_do_not() {
        let a = FileContent::new(b"x".to_vec(), 0o644).hash();
        let b = FileContent::new(b"x".to_vec(), 0o755).hash();
        let c = FileContent::new(b"x".to_vec(), 0o100_644).hash();
        assert_ne!(a, b);
        assert_eq!(a, c);
        assert_ne!(a, FileContent::new(b"y".to_vec(), 0o644).hash());
    }
}
