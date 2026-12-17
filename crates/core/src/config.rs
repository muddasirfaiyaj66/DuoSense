//! Where DuoSense keeps its files (certificate, paired devices).

use std::path::PathBuf;

pub const DEFAULT_PORT: u16 = 47823;

/// `%APPDATA%\DuoSense` / `~/Library/Application Support/DuoSense` / `~/.config/duosense`,
/// or `$DUOSENSE_CONFIG_DIR` when set (portable installs, tests).
pub fn default_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("DUOSENSE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    directories::ProjectDirs::from("", "", "DuoSense")
        .map(|d| d.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from(".duosense"))
}
