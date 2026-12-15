use sha2::{Digest, Sha256};
use std::fmt::Write;
use std::path::Path;

pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub fn lock_hash(root: &Path, lock: &str) -> Option<String> {
    let file = root.join(lock);
    if !file.is_file() {
        return None;
    }
    let bytes = std::fs::read(&file).ok()?;
    sha256_hex(&bytes).get(..12).map(String::from)
}

pub fn short(text: &str, n: usize) -> String {
    sha256_hex(text.as_bytes()).chars().take(n).collect()
}

pub fn is_hex12(s: &str) -> bool {
    s.len() == 12
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn entry_hash(entry: &str) -> Option<String> {
    let (_, hash) = entry.rsplit_once('-')?;
    is_hex12(hash).then(|| hash.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_is_standard() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn entry_hash_needs_twelve_hex() {
        assert_eq!(
            entry_hash("/s/p/vendor-0123456789ab").as_deref(),
            Some("0123456789ab")
        );
        assert_eq!(entry_hash("vendor-0123"), None);
    }

    #[test]
    fn entry_hash_of_store_entries() {
        assert_eq!(
            entry_hash("/s/p/vendor-0123456789ab").as_deref(),
            Some("0123456789ab"),
            "wto_entry_hash reads the entry name"
        );
        assert_eq!(
            entry_hash("/s/p/vendor"),
            None,
            "wto_entry_hash ignores anything else"
        );
    }
}
