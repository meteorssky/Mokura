//! 桌面版更新套件（DIST-02、SIG-05、F25、N13）：只向自己的伺服器查詢；
//! 套件以 minisign 簽章，簽章的可信註解必須帶檔名與版本，防止拿舊版或別的檔案冒充。

use std::path::{Path, PathBuf};

use minisign_verify::{PublicKey, Signature};

use crate::{Client, Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub file: String,
    pub size: u64,
    pub signature: String,
}

/// 可信註解的內容；發行時以 `minisign -S -t "<這個字串>"` 簽章
pub fn comment(file: &str, version: &str) -> String {
    format!("file:{file} version:{version}")
}

fn numbers(version: &str) -> Vec<u64> {
    version
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    numbers(candidate) > numbers(current)
}

/// 伺服器上有沒有比 `current` 新的版本
pub fn check(client: &Client, current: &str) -> Result<Option<Release>> {
    let value = match client.get("/desktop") {
        Ok(value) => value,
        Err(Error::Server { status: 404, .. }) => return Ok(None),
        Err(error) => return Err(error),
    };
    let text = |key: &str| value[key].as_str().unwrap_or_default().to_owned();
    let release = Release {
        version: text("version"),
        file: text("file"),
        size: value["size"].as_u64().unwrap_or_default(),
        signature: text("signature"),
    };
    Ok(is_newer(&release.version, current).then_some(release))
}

/// 大小、簽章、檔名與版本全部相符才算數
pub fn verify(public_key: &str, release: &Release, current: &str, bytes: &[u8]) -> Result<()> {
    let fail = |why: &str| Err(Error::Local(format!("更新套件驗證失敗：{why}")));
    if !is_newer(&release.version, current) {
        return fail("不是較新的版本");
    }
    if bytes.len() as u64 != release.size {
        return fail("大小不符");
    }
    let key = PublicKey::from_base64(public_key.trim())
        .map_err(|_| Error::Local("更新公鑰格式不對".into()))?;
    let Ok(signature) = Signature::decode(&release.signature) else {
        return fail("簽章格式不對");
    };
    if key.verify(bytes, &signature, false).is_err() {
        return fail("簽章不符");
    }
    // verify 已確認可信註解沒有被改過
    if signature.trusted_comment() != comment(&release.file, &release.version) {
        return fail("簽章的檔名或版本不符");
    }
    Ok(())
}

/// 下載並驗證後才寫到 `directory`；驗證失敗不留下任何檔案
pub fn download(
    client: &Client,
    public_key: &str,
    release: &Release,
    current: &str,
    directory: &Path,
) -> Result<PathBuf> {
    // 檔名來自伺服器，不可帶路徑
    if release.file.is_empty()
        || release.file.contains(['/', '\\', ':'])
        || release.file.starts_with('.')
    {
        return Err(Error::Local("更新套件的檔名不合法".into()));
    }
    let bytes = client.bytes("/desktop/download")?;
    verify(public_key, release, current, &bytes)?;
    let target = directory.join(&release.file);
    std::fs::create_dir_all(directory)
        .and_then(|()| mokura_core::write_atomic(&target, &bytes))
        .map_err(|error| Error::Local(format!("寫不進下載資料夾：{error}")))?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn signed(file: &str, version: &str, bytes: &[u8]) -> (String, Release) {
        let keys = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .unwrap();
        let signature = minisign::sign(
            Some(&keys.pk),
            &keys.sk,
            Cursor::new(bytes),
            Some(&comment(file, version)),
            None,
        )
        .unwrap()
        .into_string();
        let release = Release {
            version: version.into(),
            file: file.into(),
            size: bytes.len() as u64,
            signature,
        };
        (keys.pk.to_base64(), release)
    }

    /// SIG-05：竄改套件、換檔名、降版、換金鑰都被拒。
    #[test]
    fn sig05_rejects_tampering_renaming_and_downgrade() {
        let bytes = b"new desktop build";
        let (key, release) = signed("mokura-0.2.0.exe", "0.2.0", bytes);
        verify(&key, &release, "0.1.0", bytes).unwrap();

        assert!(verify(&key, &release, "0.2.0", bytes).is_err(), "同版");
        assert!(verify(&key, &release, "0.3.0", bytes).is_err(), "降版");
        assert!(verify(&key, &release, "0.1.0", b"new desktop builD").is_err());
        assert!(verify(&key, &release, "0.1.0", b"short").is_err());
        for forged in [
            Release {
                file: "other.exe".into(),
                ..release.clone()
            },
            Release {
                version: "9.0.0".into(),
                ..release.clone()
            },
            Release {
                signature: release.signature.replace("version:0.2.0", "version:9.0.0"),
                version: "9.0.0".into(),
                ..release.clone()
            },
        ] {
            assert!(verify(&key, &forged, "0.1.0", bytes).is_err(), "{forged:?}");
        }
        let (other, _) = signed("mokura-0.2.0.exe", "0.2.0", bytes);
        assert!(verify(&other, &release, "0.1.0", bytes).is_err());
        assert!(is_newer("0.10.0", "0.9.0") && !is_newer("0.1.0", "0.1.0"));
    }
}
