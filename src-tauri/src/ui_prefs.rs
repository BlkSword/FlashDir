//! 界面级偏好（与前端 useSettings 的 localStorage 分开）。
//!
//! 关闭窗口的策略必须由 Rust 侧读取：关窗事件发生在 Tauri 里，那一刻 WebView 可能已经销毁，
//! 让前端临时决定「关还是藏」既不可靠也会闪烁。
//!
//! 存放位置：~/.flashdir/ui-prefs.json（与 diag.log 同目录，只有一处数据目录）。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use parking_lot::Mutex;
use std::sync::OnceLock;

/// 关闭主窗口时的行为
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CloseAction {
    /// 每次都问用户（默认，也就是「首次关闭」的形态）
    Ask,
    /// 最小化到系统托盘
    Tray,
    /// 直接退出程序
    Quit,
}

impl Default for CloseAction {
    fn default() -> Self {
        CloseAction::Ask
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiPrefs {
    /// 关闭主窗口时的行为
    #[serde(default)]
    pub close_action: CloseAction,
    /// 托盘是否用「监听中」图标与提示（关掉后保持静态图标）
    #[serde(default = "default_true")]
    pub tray_watch_indicator: bool,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            close_action: CloseAction::Ask,
            tray_watch_indicator: true,
        }
    }
}

static PREFS: OnceLock<Mutex<UiPrefs>> = OnceLock::new();

/// 与 diag 共用数据目录：日志在 ~/.flashdir/diag.log，取它的父目录
fn prefs_path() -> PathBuf {
    let log = flashdir::diag::log_path();
    log.parent()
        .map(|d| d.join("ui-prefs.json"))
        .unwrap_or_else(|| PathBuf::from("ui-prefs.json"))
}

fn load_from_disk() -> UiPrefs {
    match std::fs::read_to_string(prefs_path()) {
        // 手改坏了不能让程序起不来：解析失败一律回默认值
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => UiPrefs::default(),
    }
}

fn save_to_disk(prefs: &UiPrefs) {
    let path = prefs_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(prefs) {
        let _ = std::fs::write(&path, text);
    }
}

fn cell() -> &'static Mutex<UiPrefs> {
    PREFS.get_or_init(|| Mutex::new(load_from_disk()))
}

pub fn get() -> UiPrefs {
    cell().lock().clone()
}

pub fn close_action() -> CloseAction {
    cell().lock().close_action
}

pub fn set_close_action(action: CloseAction) {
    let mut guard = cell().lock();
    guard.close_action = action;
    save_to_disk(&guard);
}

pub fn set_tray_watch_indicator(on: bool) {
    let mut guard = cell().lock();
    guard.tray_watch_indicator = on;
    save_to_disk(&guard);
}