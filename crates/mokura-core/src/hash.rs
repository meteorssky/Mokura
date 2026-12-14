//! 內容 hash（COR-01）。全系統只用這一個函式：`base_hash` 比對、索引增量更新都靠它。

use sha2::{Digest as _, Sha256};

/// 對檔案的原始位元組（含 BOM 與換行）計算 SHA-256，回傳小寫十六進位。
pub fn content_hash(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// COR-01：固定演算法；BOM 與換行不同即視為不同內容。
    #[test]
    fn cor01_hash_covers_raw_bytes() {
        assert_eq!(
            content_hash(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_ne!(content_hash(b"a\n"), content_hash(b"a\r\n"));
        assert_ne!(content_hash(b"a"), content_hash(b"\xEF\xBB\xBFa"));
    }

    proptest! {
        #[test]
        fn cor01_hash_is_stable(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let hash = content_hash(&bytes);
            prop_assert_eq!(hash.len(), 64);
            prop_assert_eq!(hash, content_hash(&bytes.clone()));
        }
    }
}
