//! 各機專屬的狀態，放在 `%APPDATA%\Mokura`，不進筆記庫。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// `mode` 的值：連線模式
pub const REMOTE: &str = "remote";

/// 外觀主題偏好（存在本機設定檔）
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ThemePref {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePref {
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "跟隨系統",
            Self::Light => "淺色",
            Self::Dark => "深色",
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// 本機模式的筆記資料夾與上次開啟的檔案
    pub vault: Option<PathBuf>,
    pub file: Option<PathBuf>,
    /// `Some("remote")` 時啟動進連線模式
    pub mode: Option<String>,
    /// 連線模式的伺服器網址與上次開啟的筆記（token 不在這裡）
    pub server: Option<String>,
    pub remote_file: Option<String>,
    /// 外觀主題偏好（預設跟隨系統）
    pub theme: ThemePref,
    /// 專注模式與打字機模式（E30）
    pub focus_mode: bool,
    pub typewriter_mode: bool,
    /// 目前的專案或群組（W14），寫法同 Web 版；本機與連線模式各一個
    pub local_scope: Option<String>,
    pub remote_scope: Option<String>,
}

impl Config {
    pub fn default_path() -> Option<PathBuf> {
        dirs::config_dir().map(|dir| dir.join("Mokura").join("config.json"))
    }

    /// 讀不到或格式錯誤就用預設值
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, serde_json::to_vec_pretty(self)?)
    }
}
