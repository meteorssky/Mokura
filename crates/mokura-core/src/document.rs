//! 單一文件的讀寫與外部修改偵測（E5、E6）。

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const BOM: &[u8] = b"\xEF\xBB\xBF";

/// 磁碟上的換行格式。混用兩種換行的檔案視為 `Lf`，內容裡的 `\r` 原樣保留。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineEnding {
    #[default]
    Lf,
    CrLf,
}

/// 一個檔案的外觀：有沒有 BOM、用哪種換行。編輯器只看 `\n`，寫回時照原樣還原。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Format {
    pub bom: bool,
    pub ending: LineEnding,
}

impl Format {
    /// 拆出外觀與給編輯器用的文字
    pub fn decode(content: &str) -> (Self, String) {
        let bom = content.starts_with('\u{feff}');
        let body = content.strip_prefix('\u{feff}').unwrap_or(content);
        let ending = detect_ending(body);
        let text = match ending {
            LineEnding::CrLf => body.replace("\r\n", "\n"),
            LineEnding::Lf => body.to_owned(),
        };
        (Self { bom, ending }, text)
    }

    pub fn encode(self, text: &str) -> Vec<u8> {
        let mut bytes = if self.bom { BOM.to_vec() } else { Vec::new() };
        match self.ending {
            LineEnding::Lf => bytes.extend_from_slice(text.as_bytes()),
            // 先收斂成 \n，避免貼上的 CRLF 變成 \r\r\n
            LineEnding::CrLf => {
                bytes.extend_from_slice(text.replace("\r\n", "\n").replace('\n', "\r\n").as_bytes())
            }
        }
        bytes
    }
}

#[derive(Debug)]
pub enum SaveError {
    /// 檔案在上次讀寫之後被其他程式改過或刪除，沒有寫入任何東西。
    ExternallyChanged,
    Io(io::Error),
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ExternallyChanged => f.write_str("檔案已被其他程式修改，未覆蓋"),
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for SaveError {}

impl From<io::Error> for SaveError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// 一篇已開啟的筆記。
#[derive(Debug)]
pub struct Document {
    path: PathBuf,
    /// 上次讀入或寫出的原始位元組，用來偵測外部修改。
    disk: Vec<u8>,
    format: Format,
}

impl Document {
    /// 讀取檔案，回傳文件與給編輯器用的文字（換行一律為 `\n`）。
    /// 非 UTF-8 的檔案回傳錯誤，避免存檔時毀損內容。
    pub fn open(path: impl Into<PathBuf>) -> io::Result<(Self, String)> {
        let path = path.into();
        let disk = fs::read(&path)?;
        let content = std::str::from_utf8(&disk)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "檔案不是 UTF-8 編碼"))?;
        let (format, text) = Format::decode(content);
        Ok((Self { path, disk, format }, text))
    }

    /// 建立新檔；目標已存在時回傳錯誤，不覆蓋。
    pub fn create(path: impl Into<PathBuf>, text: &str) -> io::Result<Self> {
        let path = path.into();
        let doc = Self {
            path,
            disk: Vec::new(),
            format: Format::default(),
        };
        let bytes = doc.encode(text);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&doc.path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(Self { disk: bytes, ..doc })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 檔案已被改名或移動，之後的讀寫改用新路徑。
    pub fn relocate(&mut self, path: PathBuf) {
        self.path = path;
    }

    /// 上次讀寫的磁碟內容 hash，草稿以它為編輯起點
    pub fn base_hash(&self) -> String {
        crate::hash::content_hash(&self.disk)
    }

    /// 編輯器文字與磁碟內容是否不同。
    pub fn is_modified(&self, text: &str) -> bool {
        self.encode(text) != self.disk
    }

    /// 磁碟上的檔案是否已不是上次讀寫的內容。
    pub fn changed_on_disk(&self) -> io::Result<bool> {
        match fs::read(&self.path) {
            Ok(bytes) => Ok(bytes != self.disk),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
            Err(error) => Err(error),
        }
    }

    /// 以暫存檔加改名的方式寫入。內容沒變就不寫；磁碟被別人改過則拒絕。
    ///
    /// 檢查與改名之間仍有極短的空窗，無法完全排除同步工具恰好在此時寫入。
    pub fn save(&mut self, text: &str) -> Result<(), SaveError> {
        if self.changed_on_disk()? {
            return Err(SaveError::ExternallyChanged);
        }
        let bytes = self.encode(text);
        if bytes == self.disk {
            return Ok(());
        }
        let written = replace_if(&self.path, &bytes, || {
            self.changed_on_disk().map(|changed| !changed)
        })?;
        if !written {
            return Err(SaveError::ExternallyChanged);
        }
        self.disk = bytes;
        Ok(())
    }

    fn encode(&self, text: &str) -> Vec<u8> {
        self.format.encode(text)
    }
}

/// 只有「每個換行都是 CRLF」才視為 CRLF，否則轉換會改到未編輯的內容。
pub(crate) fn detect_ending(text: &str) -> LineEnding {
    let lf = text.matches('\n').count();
    if lf > 0 && text.matches("\r\n").count() == lf {
        LineEnding::CrLf
    } else {
        LineEnding::Lf
    }
}

/// 原子寫入：同資料夾的暫存檔、fsync、改名。失敗不留半寫檔案。
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    replace_if(path, bytes, || Ok(true)).map(|_| ())
}

static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(0);

/// 同 [`write_atomic`]，但在暫存檔寫完、改名之前才呼叫 `unchanged` 確認目標沒被別人動過。
/// 回傳 `false` 表示沒有寫入。比對放在 `fsync` 之後，讓外部寫入能插進來的空窗只剩改名那一瞬間。
pub fn replace_if(
    path: &Path,
    bytes: &[u8],
    unchanged: impl FnOnce() -> io::Result<bool>,
) -> io::Result<bool> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "路徑沒有檔名"))?;
    let (temp, mut file) = {
        let mut attempt = 0;
        loop {
            let seq = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() as u64);
            let mut seed = Vec::with_capacity(20);
            seed.extend_from_slice(&std::process::id().to_le_bytes());
            seed.extend_from_slice(&seq.to_le_bytes());
            seed.extend_from_slice(&nanos.to_le_bytes());
            let tag = crate::hash::content_hash(&seed);
            let candidate = path.with_file_name(format!(
                ".{}.{}.mokura-tmp",
                name.to_string_lossy(),
                &tag[..12]
            ));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(file) => break (candidate, file),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempt < 16 => {
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        }
    };
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if !unchanged()? {
            return Ok(false);
        }
        fs::rename(&temp, path)?;
        Ok(true)
    })();
    if !matches!(result, Ok(true)) {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    /// T14：BOM 與各種換行在「開啟、編輯、改回、存檔」後位元組不變。
    #[test]
    fn preserves_bom_and_line_endings() {
        let dir = TempDir::new("endings");
        let cases: [&[u8]; 5] = [
            b"a\nb\n",
            b"a\r\nb\r\n",
            b"\xEF\xBB\xBF# \xE6\xA8\x99\xE9\xA1\x8C\r\n",
            b"mixed\r\nlf\n",
            b"no newline",
        ];
        for (index, original) in cases.iter().enumerate() {
            let path = dir.0.join(format!("{index}.md"));
            fs::write(&path, original).unwrap();
            let (mut doc, text) = Document::open(&path).unwrap();
            assert!(!doc.is_modified(&text), "case {index}");
            doc.save(&format!("{text}x")).unwrap();
            doc.save(&text).unwrap();
            assert_eq!(fs::read(&path).unwrap(), *original, "case {index}");
        }
    }

    #[test]
    fn new_lines_follow_file_style() {
        let dir = TempDir::new("style");
        let path = dir.0.join("a.md");
        fs::write(&path, "a\r\n").unwrap();
        let (mut doc, _) = Document::open(&path).unwrap();
        doc.save("a\nb\r\nc\n").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"a\r\nb\r\nc\r\n");
    }

    /// T14：外部改檔或刪檔後不覆蓋。
    #[test]
    fn refuses_to_overwrite_external_change() {
        let dir = TempDir::new("external");
        let path = dir.0.join("a.md");
        fs::write(&path, "mine").unwrap();
        let (mut doc, _) = Document::open(&path).unwrap();
        fs::write(&path, "theirs").unwrap();
        assert!(matches!(
            doc.save("edited"),
            Err(SaveError::ExternallyChanged)
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), "theirs");
        fs::remove_file(&path).unwrap();
        assert!(matches!(
            doc.save("edited"),
            Err(SaveError::ExternallyChanged)
        ));
        assert!(!path.exists());
    }

    #[test]
    fn create_never_overwrites_and_rejects_non_utf8() {
        let dir = TempDir::new("create");
        let path = dir.0.join("a.md");
        Document::create(&path, "first").unwrap();
        assert!(Document::create(&path, "second").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "first");
        fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert!(Document::open(&path).is_err());
    }

    /// N1：寫暫存檔期間目標被改掉就不取代。
    #[test]
    fn n1_replace_if_checks_right_before_renaming() {
        let dir = TempDir::new("replace-if");
        let path = dir.0.join("a.md");
        fs::write(&path, "old").unwrap();
        let written = replace_if(&path, b"mine", || {
            fs::write(&path, "theirs")?;
            Ok(fs::read(&path)? == b"old")
        })
        .unwrap();
        assert!(!written);
        assert_eq!(fs::read(&path).unwrap(), b"theirs");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    /// L5：replace_if 若存在殘留暫存檔名（非預測性命名＋create_new）不得被覆寫，仍應成功安全寫入。
    #[test]
    fn l5_replace_if_uses_unpredictable_create_new_temp() {
        let dir = TempDir::new("replace-tmp");
        let path = dir.0.join("a.md");
        let predictable = dir
            .0
            .join(format!(".a.md.{}.mokura-tmp", std::process::id()));
        fs::write(&predictable, "untouched").unwrap();
        assert!(replace_if(&path, b"new", || Ok(true)).unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(fs::read(&predictable).unwrap(), b"untouched");
    }

    #[test]
    fn save_leaves_no_temp_file() {
        let dir = TempDir::new("temp");
        let path = dir.0.join("a.md");
        let mut doc = Document::create(&path, "a").unwrap();
        doc.save("b").unwrap();
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }
}
