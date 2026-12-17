//! 內容 hash（COR-01）。全系統只用這一個函式：`base_hash` 比對、索引增量更新都靠它。

use std::io::{self, Read as _};
use std::path::Path;

use sha2::{Digest as _, Sha256};

/// 對檔案的原始位元組（含 BOM 與換行）計算 SHA-256，回傳小寫十六進位。
pub fn content_hash(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// 與 [`content_hash`] 相同，但以串流讀取：大檔案（附件）不整個讀進記憶體（DL-111）。
pub fn file_hash(path: &Path) -> io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 << 10];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => hasher.update(&buffer[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(hex(&hasher.finalize()))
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

    /// DL-111：串流雜湊與整檔雜湊結果相同（跨越多個緩衝區、空檔案）
    #[test]
    fn dl111_streamed_hash_matches_whole_file_hash() {
        let dir = std::env::temp_dir().join(format!("mokura-hash-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let big: Vec<u8> = (0..300_000_u32).map(|n| (n % 251) as u8).collect();
        for bytes in [Vec::new(), b"abc".to_vec(), big] {
            let file = dir.join("blob.bin");
            std::fs::write(&file, &bytes).unwrap();
            assert_eq!(file_hash(&file).unwrap(), content_hash(&bytes));
        }
        assert!(file_hash(&dir.join("missing.bin")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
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
