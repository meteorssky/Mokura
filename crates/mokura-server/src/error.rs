//! 統一錯誤格式（SRV-04、F13）：穩定代碼、訊息、下一步提示。REST、MCP、CLI 共用。

use std::borrow::Cow;

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    InvalidRequest,
    InvalidName,
    Unauthorized,
    Forbidden,
    NotFound,
    MethodNotAllowed,
    AlreadyExists,
    Conflict,
    TooLarge,
    Unprocessable,
    RateLimited,
    ClientOutdated,
    Unsupported,
    Internal,
}

impl Code {
    pub const ALL: [Self; 14] = [
        Self::InvalidRequest,
        Self::InvalidName,
        Self::Unauthorized,
        Self::Forbidden,
        Self::NotFound,
        Self::MethodNotAllowed,
        Self::AlreadyExists,
        Self::Conflict,
        Self::TooLarge,
        Self::Unprocessable,
        Self::RateLimited,
        Self::ClientOutdated,
        Self::Unsupported,
        Self::Internal,
    ];

    pub fn status(self) -> u16 {
        match self {
            Self::InvalidRequest | Self::InvalidName => 400,
            Self::Unauthorized => 401,
            Self::Forbidden => 403,
            Self::NotFound => 404,
            Self::MethodNotAllowed => 405,
            Self::AlreadyExists | Self::Conflict => 409,
            Self::TooLarge => 413,
            Self::Unprocessable => 422,
            Self::ClientOutdated => 426,
            Self::RateLimited => 429,
            Self::Unsupported => 501,
            Self::Internal => 500,
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::InvalidRequest => "檢查參數名稱與型別。",
            Self::InvalidName => {
                "用 / 分隔的相對路徑，筆記以 .md 結尾；不可含 .. \\ : * ? \" < > |，不可用點開頭。"
            }
            Self::Unauthorized => "帶上有效的 token（Authorization: Bearer）。",
            Self::Forbidden => {
                "這個 token 沒有此權限；請確認範圍（read／write）與來源（token 管理限 Web 登入；刪除須為可寫 key）。"
            }
            Self::NotFound => "先用列出或搜尋確認路徑。",
            Self::MethodNotAllowed => "查看 /api/v1/openapi.json 中這個路徑支援的方法。",
            Self::AlreadyExists => "換一個名稱（不分大小寫），或改用更新。",
            Self::Conflict => "重新讀取取得目前內容與 hash，合併後再送出。",
            Self::TooLarge => "拆成較小的檔案。",
            Self::Unprocessable => {
                "檢查請求內容格式（如短記錄不可空白、不可含分界行、code fence 須閉合，或冪等鍵不可用於不同內容）。"
            }
            Self::RateLimited => "等候 retry_after 秒後再試。",
            Self::ClientOutdated => "更新客戶端到能力清單要求的版本。",
            Self::Unsupported => "這個操作沒有提供。",
            Self::Internal => "查看服務端日誌；內容沒有被丟棄時可直接重試。",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Error {
    pub code: Code,
    pub message: String,
    pub hint: Cow<'static, str>,
    /// 衝突時：伺服器目前的 hash
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_hash: Option<String>,
    /// 衝突時：伺服器目前的內容
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<u64>,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: Cow::Borrowed(code.hint()),
            current_hash: None,
            current_content: None,
            retry_after: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<Cow<'static, str>>) -> Self {
        self.hint = hint.into();
        self
    }

    pub fn not_found() -> Self {
        Self::new(Code::NotFound, "找不到")
    }

    pub fn forbidden() -> Self {
        Self::new(Code::Forbidden, "沒有權限")
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(Code::InvalidRequest, message)
    }

    /// 內部錯誤的細節只進除錯日誌（可能含路徑），回應給固定訊息
    pub fn internal(detail: impl std::fmt::Display) -> Self {
        tracing::error!("內部錯誤");
        tracing::debug!("內部錯誤：{detail}");
        Self::new(Code::Internal, "服務端發生錯誤")
    }

    pub fn conflict(current: &[u8]) -> Self {
        Self {
            current_hash: Some(mokura_core::hash::content_hash(current)),
            current_content: String::from_utf8(current.to_vec()).ok(),
            ..Self::new(Code::Conflict, "base_hash 與目前版本不符，沒有寫入任何東西")
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}（{}）", self.message, self.hint)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::internal(error)
    }
}

impl From<mokura_core::vault::VaultError> for Error {
    fn from(error: mokura_core::vault::VaultError) -> Self {
        use mokura_core::vault::VaultError as V;
        match error {
            V::InvalidName(_) => Self::new(Code::InvalidName, error.to_string()),
            V::AlreadyExists => Self::new(Code::AlreadyExists, error.to_string()),
            V::OutsideVault => Self::new(Code::InvalidName, error.to_string()),
            V::Io(error) => Self::internal(error),
        }
    }
}

impl From<mokura_core::memo::MemoError> for Error {
    fn from(error: mokura_core::memo::MemoError) -> Self {
        use mokura_core::memo::MemoError as M;
        match error {
            M::EmptyContent | M::ContainsDelimiter | M::UnclosedCodeFence => {
                Self::new(Code::Unprocessable, error.to_string())
            }
            M::InvalidDate | M::InvalidTime => Self::invalid(error.to_string()),
            M::BlockNotFound => Self::new(Code::NotFound, error.to_string()),
            M::DuplicateBlockTime | M::DayFull => Self::new(Code::Conflict, error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SRV-04：每個代碼都有提示與錯誤狀態碼。
    #[test]
    fn srv04_every_code_has_hint_and_status() {
        for code in Code::ALL {
            assert!(!code.hint().is_empty());
            assert!(code.status() >= 400);
        }
    }
}
