use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context, Result};
use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

use crate::worker::UiNotifier;

const MAX_LOG_LINES: usize = 2000;

struct LogStore {
    history: VecDeque<String>,
    pending: Vec<String>,
    needs_full_refresh: bool,
    notifier: Option<Arc<UiNotifier>>,
}

impl LogStore {
    fn new() -> Self {
        Self {
            history: VecDeque::with_capacity(256),
            pending: Vec::new(),
            needs_full_refresh: false,
            notifier: None,
        }
    }
}

pub enum LogUpdate {
    None,
    Append(String),
    ReplaceAll(String),
}

static LOG_STORE: OnceLock<Mutex<LogStore>> = OnceLock::new();

fn store() -> &'static Mutex<LogStore> {
    LOG_STORE.get_or_init(|| Mutex::new(LogStore::new()))
}

/// 実行ファイル（`.exe`）が配置されているディレクトリを返す。
pub fn exe_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("実行ファイルパスの取得に失敗しました")?;
    let dir = exe
        .parent()
        .context("実行ファイルの親ディレクトリの取得に失敗しました")?;
    Ok(dir.to_path_buf())
}

/// ログ追加時に UI スレッドへ通知するための `UiNotifier` を登録する。
pub fn set_notifier(notifier: Arc<UiNotifier>) {
    let mut guard = store().lock().unwrap_or_else(|e| e.into_inner());
    guard.notifier = Some(notifier);
    if !guard.history.is_empty() {
        guard.needs_full_refresh = true;
        guard.pending.clear();
        if let Some(n) = &guard.notifier {
            n.notify();
        }
    }
}

/// UI 側のログウィンドウへ反映すべき差分（または全件）を取り出す。
pub fn take_updates() -> LogUpdate {
    let mut guard = store().lock().unwrap_or_else(|e| e.into_inner());
    if guard.needs_full_refresh {
        guard.needs_full_refresh = false;
        guard.pending.clear();
        let mut text = String::new();
        for line in &guard.history {
            text.push_str(line);
            text.push_str("\r\n");
        }
        return LogUpdate::ReplaceAll(text);
    }

    if guard.pending.is_empty() {
        return LogUpdate::None;
    }

    let mut text = String::new();
    for line in guard.pending.drain(..) {
        text.push_str(&line);
        text.push_str("\r\n");
    }
    LogUpdate::Append(text)
}

fn format_local_timestamp() -> String {
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

fn write_log(level: &str, msg: &str) {
    let ts = format_local_timestamp();
    let line = format!("[{ts}] [{level}] {msg}");

    let notifier = {
        let mut guard = store().lock().unwrap_or_else(|e| e.into_inner());
        if guard.history.len() >= MAX_LOG_LINES {
            guard.history.pop_front();
            guard.needs_full_refresh = true;
        }
        guard.history.push_back(line.clone());
        if !guard.needs_full_refresh {
            guard.pending.push(line);
        }
        guard.notifier.clone()
    };

    if let Some(n) = notifier {
        n.notify();
    }
}

pub fn info(msg: impl AsRef<str>) {
    write_log("INFO", msg.as_ref());
}

pub fn warn(msg: impl AsRef<str>) {
    write_log("WARN", msg.as_ref());
}

pub fn error(msg: impl AsRef<str>) {
    write_log("ERROR", msg.as_ref());
}
