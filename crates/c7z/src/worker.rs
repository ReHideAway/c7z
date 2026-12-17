use std::collections::HashSet;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END,
};
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::archive_reader;
use crate::db::{self, ArchiveRecord, ArchiveStatus, Database};
use crate::drives;
use crate::efu;
use crate::everything;
use crate::file_info;
use crate::logger;

/// UI 通知用の抽象（Win32 HWND へ `PostMessageW` する）。
pub struct UiNotifier {
    hwnd: AtomicIsize,
    msg_id: u32,
}

impl UiNotifier {
    pub fn new(msg_id: u32) -> Self {
        Self {
            hwnd: AtomicIsize::new(0),
            msg_id,
        }
    }

    pub fn set_hwnd(&self, hwnd: HWND) {
        self.hwnd.store(hwnd as isize, Ordering::Release);
    }

    pub fn clear_hwnd(&self) {
        self.hwnd.store(0, Ordering::Release);
    }

    pub fn notify(&self) {
        let raw = self.hwnd.load(Ordering::Acquire);
        if raw != 0 {
            let hwnd = raw as HWND;
            unsafe {
                PostMessageW(hwnd, self.msg_id, 0, 0);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    Running,
    Paused,
    Stopping,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerPhase {
    Idle,
    Scanning,
    Indexing,
    Exporting,
    Paused,
    Stopping,
    Error(String),
}

#[derive(Debug, Clone)]
pub struct ProgressSnapshot {
    pub phase: WorkerPhase,
    pub run_mode: RunMode,
    pub total: usize,
    pub processed: usize,
    pub registered: usize,
    pub skipped: usize,
    pub deleted: usize,
    pub unchanged: usize,
}

impl Default for ProgressSnapshot {
    fn default() -> Self {
        Self {
            phase: WorkerPhase::Scanning,
            run_mode: RunMode::Running,
            total: 0,
            processed: 0,
            registered: 0,
            skipped: 0,
            deleted: 0,
            unchanged: 0,
        }
    }
}

impl ProgressSnapshot {
    /// トレイアイコンのツールチップ文字列を生成する（Windows のツールチップ上限 127 文字以内に収める）。
    pub fn tooltip_text(&self) -> String {
        match &self.phase {
            WorkerPhase::Scanning => "c7z: 一覧取得中...".to_string(),
            WorkerPhase::Indexing => {
                format!("c7z: 登録中 ({} / {})", self.processed, self.total)
            }
            WorkerPhase::Exporting => "c7z: EFU 出力中...".to_string(),
            WorkerPhase::Paused => {
                if self.total > 0 {
                    format!("c7z: 一時停止中 ({} / {})", self.processed, self.total)
                } else {
                    "c7z: 一時停止中".to_string()
                }
            }
            WorkerPhase::Idle => {
                format!(
                    "c7z: 待機中 (対象 {} 件 / 登録 {} / スキップ {})",
                    self.total, self.registered, self.skipped
                )
            }
            WorkerPhase::Stopping => "c7z: 終了処理中...".to_string(),
            WorkerPhase::Error(msg) => {
                let mut s = format!("c7z: エラー - {msg}");
                if s.chars().count() > 120 {
                    s = s.chars().take(117).collect::<String>() + "...";
                }
                s
            }
        }
    }

    /// 右クリックメニュー先頭の状態表示テキストを生成する。
    pub fn menu_status_text(&self) -> String {
        match &self.phase {
            WorkerPhase::Scanning => "状態: 一覧取得中...".to_string(),
            WorkerPhase::Indexing => format!(
                "状態: 登録中 ({} / {} 件)",
                self.processed, self.total
            ),
            WorkerPhase::Exporting => "状態: EFU 出力中...".to_string(),
            WorkerPhase::Paused => format!(
                "状態: 一時停止中 ({} / {} 件)",
                self.processed, self.total
            ),
            WorkerPhase::Idle => format!(
                "状態: 待機中 (計 {} / 新規 {} / スキップ {} / 削除 {})",
                self.total, self.registered, self.skipped, self.deleted
            ),
            WorkerPhase::Stopping => "状態: 終了処理中...".to_string(),
            WorkerPhase::Error(_) => "状態: エラー (ログを確認してください)".to_string(),
        }
    }
}

enum WorkerTask {
    Rescan,
    ExportOnly,
    Stop,
}

struct SharedState {
    run_mode: RunMode,
    rescan_requested: bool,
    export_efu_requested: bool,
    progress: ProgressSnapshot,
}

pub struct WorkerControl {
    state: Mutex<SharedState>,
    condvar: Condvar,
    notifier: Arc<UiNotifier>,
}

impl WorkerControl {
    pub fn new(notifier: Arc<UiNotifier>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(SharedState {
                run_mode: RunMode::Running,
                rescan_requested: true,
                export_efu_requested: false,
                progress: ProgressSnapshot::default(),
            }),
            condvar: Condvar::new(),
            notifier,
        })
    }

    pub fn snapshot(&self) -> ProgressSnapshot {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.progress.clone()
    }

    pub fn toggle_pause(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match guard.run_mode {
            RunMode::Running => {
                guard.run_mode = RunMode::Paused;
                guard.progress.run_mode = RunMode::Paused;
                if matches!(guard.progress.phase, WorkerPhase::Indexing | WorkerPhase::Scanning) {
                    guard.progress.phase = WorkerPhase::Paused;
                }
                logger::info("ユーザー操作により一時停止を要求しました");
            }
            RunMode::Paused => {
                guard.run_mode = RunMode::Running;
                guard.progress.run_mode = RunMode::Running;
                logger::info("ユーザー操作により再開を要求しました");
            }
            RunMode::Stopping => return,
        }
        self.condvar.notify_all();
        drop(guard);
        self.notifier.notify();
    }

    pub fn request_rescan(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.run_mode == RunMode::Stopping {
            return;
        }
        guard.rescan_requested = true;
        if guard.run_mode == RunMode::Paused {
            guard.run_mode = RunMode::Running;
            guard.progress.run_mode = RunMode::Running;
        }
        logger::info("ユーザー操作により再スキャンを要求しました");
        self.condvar.notify_all();
        drop(guard);
        self.notifier.notify();
    }

    pub fn request_efu_export(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.run_mode == RunMode::Stopping {
            return;
        }
        guard.export_efu_requested = true;
        if guard.run_mode == RunMode::Paused {
            guard.run_mode = RunMode::Running;
            guard.progress.run_mode = RunMode::Running;
        }
        logger::info("ユーザー操作により EFU 出力を要求しました");
        self.condvar.notify_all();
        drop(guard);
        self.notifier.notify();
    }

    pub fn request_stop(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.run_mode == RunMode::Stopping {
            return;
        }
        guard.run_mode = RunMode::Stopping;
        guard.progress.run_mode = RunMode::Stopping;
        guard.progress.phase = WorkerPhase::Stopping;
        logger::info("安全終了を要求しました");
        self.condvar.notify_all();
        drop(guard);
        self.notifier.notify();
    }

    fn is_stopping(&self) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.run_mode == RunMode::Stopping
    }

    /// `Paused` なら `Condvar::wait` で完全休止し、`Stopping` なら `false` を返す。
    fn wait_if_paused_or_check_continue(&self) -> bool {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            match guard.run_mode {
                RunMode::Stopping => return false,
                RunMode::Running => return true,
                RunMode::Paused => {
                    if guard.progress.phase != WorkerPhase::Paused {
                        guard.progress.phase = WorkerPhase::Paused;
                        self.notifier.notify();
                    }
                    guard = self.condvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
    }

    /// 待機状態で次の要求（再スキャン / EFU 出力 / 終了）を待つ。
    fn wait_for_next_task(&self) -> WorkerTask {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if guard.run_mode == RunMode::Stopping {
                return WorkerTask::Stop;
            }
            if guard.run_mode == RunMode::Running {
                if guard.rescan_requested {
                    guard.rescan_requested = false;
                    guard.export_efu_requested = false;
                    return WorkerTask::Rescan;
                }
                if guard.export_efu_requested {
                    guard.export_efu_requested = false;
                    return WorkerTask::ExportOnly;
                }
            }
            guard = self.condvar.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn update_progress(&self, f: impl FnOnce(&mut ProgressSnapshot)) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard.progress);
        guard.progress.run_mode = guard.run_mode;
        drop(guard);
        self.notifier.notify();
    }
}

/// ワーカースレッドの CPU およびディスク I/O 優先度をバックグラウンドモードに設定する RAII ガード。
struct BackgroundPriorityGuard {
    active: bool,
}

impl BackgroundPriorityGuard {
    fn enter() -> Self {
        let ok = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
        if ok == 0 {
            logger::warn(format!(
                "THREAD_MODE_BACKGROUND_BEGIN の設定に失敗しました: {}",
                std::io::Error::last_os_error()
            ));
            Self { active: false }
        } else {
            logger::info("ワーカースレッドをバックグラウンド優先度モードに設定しました");
            Self { active: true }
        }
    }
}

impl Drop for BackgroundPriorityGuard {
    fn drop(&mut self) {
        if self.active {
            let ok = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END) };
            if ok == 0 {
                logger::warn(format!(
                    "THREAD_MODE_BACKGROUND_END の解除に失敗しました: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }
    }
}

/// バックグラウンドワーカースレッドを起動する。
pub fn spawn_worker(
    db_path: PathBuf,
    efu_path: PathBuf,
    control: Arc<WorkerControl>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("c7z-worker".to_string())
        .spawn(move || {
            worker_main(db_path, efu_path, control);
        })
        .expect("ワーカースレッドの起動に失敗しました")
}

fn worker_main(db_path: PathBuf, efu_path: PathBuf, control: Arc<WorkerControl>) {
    let _prio_guard = BackgroundPriorityGuard::enter();
    logger::info(format!(
        "ワーカースレッドを開始しました (DB: {}, EFU: {})",
        db_path.display(),
        efu_path.display()
    ));

    let mut db_opt: Option<Database> = None;

    loop {
        let task = control.wait_for_next_task();
        if matches!(task, WorkerTask::Stop) {
            break;
        }

        if db_opt.is_none() {
            match Database::open(&db_path) {
                Ok(db) => {
                    db_opt = Some(db);
                }
                Err(err) => {
                    logger::error(format!("DB オープン失敗: {err:#}"));
                    control.update_progress(|p| {
                        p.phase = WorkerPhase::Error(format!("DB オープン失敗: {err}"));
                    });
                    continue;
                }
            }
        }

        if let Some(db) = db_opt.as_mut() {
            match task {
                WorkerTask::Rescan => run_sync_cycle(db, &efu_path, &control),
                WorkerTask::ExportOnly => run_efu_export(db, &efu_path, &control),
                WorkerTask::Stop => break,
            }
        }
    }

    // SQLite 接続を明示的にドロップして正常クローズする
    drop(db_opt);
    logger::info("ワーカースレッドを正常終了しました");
}

fn run_efu_export(db: &Database, efu_path: &Path, control: &WorkerControl) {
    if control.is_stopping() {
        return;
    }
    control.update_progress(|p| {
        p.phase = WorkerPhase::Exporting;
    });

    match efu::export_efu(db, efu_path) {
        Ok(count) => {
            logger::info(format!(
                "EFU 出力完了: {} ({count} エントリ)",
                efu_path.display()
            ));
            control.update_progress(|p| {
                p.phase = WorkerPhase::Idle;
            });
        }
        Err(err) => {
            logger::error(format!("EFU 出力に失敗しました: {err:#}"));
            control.update_progress(|p| {
                p.phase = WorkerPhase::Error("EFU 出力失敗".to_string());
            });
        }
    }
}

fn run_sync_cycle(db: &mut Database, efu_path: &Path, control: &WorkerControl) {
    control.update_progress(|p| {
        p.phase = WorkerPhase::Scanning;
        p.total = 0;
        p.processed = 0;
        p.registered = 0;
        p.skipped = 0;
        p.deleted = 0;
        p.unchanged = 0;
    });

    // 手順 1: Everything 1.4 から対象ローカル NTFS ドライブの .7z 一覧を更新日時が古い順で取得
    let ntfs_drives = match drives::list_local_ntfs_drives() {
        Ok(d) => d,
        Err(err) => {
            logger::error(format!("ローカル NTFS ドライブの列挙に失敗しました: {err:#}"));
            control.update_progress(|p| {
                p.phase = WorkerPhase::Error("NTFS ドライブ列挙失敗".to_string());
            });
            return;
        }
    };

    if ntfs_drives.is_empty() {
        logger::warn("対象のローカル NTFS ドライブが見つかりませんでした");
        control.update_progress(|p| {
            p.phase = WorkerPhase::Idle;
        });
        return;
    }

    let paths = match everything::fetch_7z_paths(&ntfs_drives) {
        Ok(p) => p,
        Err(err) => {
            logger::error(format!("Everything からの一覧取得に失敗しました: {err:#}"));
            control.update_progress(|p| {
                p.phase = WorkerPhase::Error(err.to_string());
            });
            return;
        }
    };

    logger::info(format!(
        "スキャン開始: 対象ドライブ {:?}, 検出 .7z 件数 = {}",
        ntfs_drives,
        paths.len()
    ));

    if !control.wait_if_paused_or_check_continue() {
        return;
    }

    // 手順 2: 削除された .7z の整理（1 トランザクション）
    let deleted_count = match cleanup_deleted_archives(db, &paths) {
        Ok(n) => n,
        Err(err) => {
            if db::is_sqlite_busy(&err) {
                logger::error(format!(
                    "SQLITE_BUSY により削除同期を中断しました（強制上書きは行いません）: {err:#}"
                ));
            } else {
                logger::error(format!("削除された .7z の整理に失敗しました: {err:#}"));
            }
            control.update_progress(|p| {
                p.phase = WorkerPhase::Error("DB 削除同期失敗".to_string());
            });
            return;
        }
    };

    if deleted_count > 0 {
        logger::info(format!("削除済み .7z を DB から {deleted_count} 件削除しました"));
    }

    let total = paths.len();
    control.update_progress(|p| {
        p.phase = WorkerPhase::Indexing;
        p.total = total;
        p.deleted = deleted_count;
    });

    // 手順 3: .7z を古い方から 1 件ずつ処理
    let mut processed = 0usize;
    let mut registered = 0usize;
    let mut skipped = 0usize;
    let mut unchanged = 0usize;
    let mut last_ui_notify = Instant::now();

    for path in &paths {
        if !control.wait_if_paused_or_check_continue() {
            return;
        }
        // 一時停止から復帰した場合にフェーズを Indexing に戻す
        if control.snapshot().phase == WorkerPhase::Paused {
            control.update_progress(|p| {
                p.phase = WorkerPhase::Indexing;
            });
        }

        // 2. 対象 .7z を 1 つのファイルハンドルで開く
        let mut file = match OpenOptions::new().read(true).open(path) {
            Ok(f) => f,
            Err(err) => {
                logger::warn(format!(
                    "ファイルを開けないためスキップ（DB 未登録・次回再試行）: {path} ({err})"
                ));
                processed += 1;
                maybe_notify_progress(
                    control,
                    &mut last_ui_notify,
                    processed,
                    registered,
                    skipped,
                    unchanged,
                    false,
                );
                continue;
            }
        };

        // 3. 同一ハンドルから size, mtime, volume_serial, file_id を取得
        let info = match file_info::read_file_info(&file) {
            Ok(i) => i,
            Err(err) => {
                logger::warn(format!(
                    "ファイル情報の取得に失敗したためスキップ: {path} ({err:#})"
                ));
                processed += 1;
                maybe_notify_progress(
                    control,
                    &mut last_ui_notify,
                    processed,
                    registered,
                    skipped,
                    unchanged,
                    false,
                );
                continue;
            }
        };

        // DB に同一 path・size・mtime の確定済みレコードがあればスキップ
        match db.is_archive_up_to_date(path, info.size, info.mtime) {
            Ok(true) => {
                unchanged += 1;
                processed += 1;
                maybe_notify_progress(
                    control,
                    &mut last_ui_notify,
                    processed,
                    registered,
                    skipped,
                    unchanged,
                    false,
                );
                continue;
            }
            Ok(false) => {}
            Err(err) => {
                logger::error(format!("DB 照合エラー ({path}): {err:#}"));
                processed += 1;
                continue;
            }
        }

        // 4. DB トランザクション外で同一ハンドルからヘッダのみ解析
        let (status, error_message, entries) = match archive_reader::read_7z_entries(&mut file) {
            Ok(entries) => (ArchiveStatus::Ok, None, entries),
            Err(err) => {
                let msg = err.to_string();
                logger::warn(format!("7z 解析スキップ: {path} ({msg})"));
                (ArchiveStatus::Skipped, Some(msg), Vec::new())
            }
        };

        // ファイルハンドルは DB 書き込み前に閉じる
        drop(file);

        // 終了要求が来ていれば DB 書き込み前に安全に抜ける
        if control.is_stopping() {
            return;
        }

        // 5. 1 アーカイブ単位の原子登録（BEGIN IMMEDIATE ～ COMMIT）
        let record = ArchiveRecord {
            path: path.clone(),
            size: info.size,
            mtime: info.mtime,
            volume_serial: info.volume_serial,
            file_id: info.file_id,
            status,
            error_message,
            updated_at: db::now_unix_secs(),
        };

        if let Err(err) = db.upsert_archive(&record, &entries) {
            if db::is_sqlite_busy(&err) {
                logger::error(format!(
                    "SQLITE_BUSY により登録を中断しました（強制上書きは行いません）: {path} ({err:#})"
                ));
                control.update_progress(|p| {
                    p.phase = WorkerPhase::Error("SQLITE_BUSY: DB がロックされています".to_string());
                });
                return;
            }
            logger::error(format!("DB 登録エラー ({path}): {err:#}"));
            processed += 1;
            continue;
        }

        match status {
            ArchiveStatus::Ok => registered += 1,
            ArchiveStatus::Skipped => skipped += 1,
        }
        processed += 1;
        maybe_notify_progress(
            control,
            &mut last_ui_notify,
            processed,
            registered,
            skipped,
            unchanged,
            false,
        );
    }

    logger::info(format!(
        "スキャン完了: 対象 {total} 件 (新規/更新 {registered}, スキップ {skipped}, 変更なし {unchanged}, 削除 {deleted_count})"
    ));

    control.update_progress(|p| {
        p.processed = processed;
        p.registered = registered;
        p.skipped = skipped;
        p.unchanged = unchanged;
    });

    if deleted_count > 0 || registered > 0 || skipped > 0 || !efu_path.exists() {
        run_efu_export(db, efu_path, control);
    } else {
        logger::info("DB に変更がなく EFU ファイルも存在するため出力をスキップしました");
        control.update_progress(|p| {
            p.phase = WorkerPhase::Idle;
        });
    }
}

fn cleanup_deleted_archives(db: &mut Database, current_paths: &[String]) -> anyhow::Result<usize> {
    let existing = db.list_archive_ids_and_paths()?;
    if existing.is_empty() {
        return Ok(0);
    }

    let current_set: HashSet<String> = current_paths
        .iter()
        .map(|p| p.to_lowercase())
        .collect();

    let stale_ids: Vec<i64> = existing
        .into_iter()
        .filter(|(_, path)| !current_set.contains(&path.to_lowercase()))
        .map(|(id, _)| id)
        .collect();

    db.delete_archives_by_ids(&stale_ids)
}

fn maybe_notify_progress(
    control: &WorkerControl,
    last_notify: &mut Instant,
    processed: usize,
    registered: usize,
    skipped: usize,
    unchanged: usize,
    force: bool,
) {
    if force || last_notify.elapsed() >= Duration::from_millis(250) {
        *last_notify = Instant::now();
        control.update_progress(|p| {
            p.processed = processed;
            p.registered = registered;
            p.skipped = skipped;
            p.unchanged = unchanged;
        });
    }
}
