#![windows_subsystem = "windows"]

mod archive_reader;
mod db;
mod drives;
mod efu;
mod everything;
mod file_info;
mod icon_data;
mod instance;
mod logger;
mod tray;
mod worker;

use std::sync::Arc;

use anyhow::Result;

const DB_FILE_NAME: &str = "c7z.db";
const EFU_FILE_NAME: &str = "c7z.efu";

fn main() {
    if let Err(err) = run() {
        logger::error(format!("致命的エラーにより終了します: {err:#}"));
    }
}

fn run() -> Result<()> {
    // 1. 二重起動禁止（シングルインスタンス）: 既存インスタンスがあれば DB に触れず即終了
    let Some(_instance_guard) = instance::SingleInstanceGuard::acquire()? else {
        return Ok(());
    };

    // 2. 実行ファイルと同じフォルダに DB・EFU を配置
    let base_dir = logger::exe_dir()?;
    let db_path = base_dir.join(DB_FILE_NAME);
    let efu_path = base_dir.join(EFU_FILE_NAME);

    logger::info("c7z を起動しました");

    // 3. メインスレッドとワーカースレッド間の制御・通知を構築
    let notifier = Arc::new(worker::UiNotifier::new(tray::WM_APP_STATUS_UPDATE));
    let control = worker::WorkerControl::new(Arc::clone(&notifier));

    // 4. バックグラウンドワーカースレッドを起動
    let worker_handle = worker::spawn_worker(db_path, efu_path, Arc::clone(&control));

    // 5. メインスレッドでタスクトレイ UI と Win32 メッセージループを実行
    tray::run_tray_loop(control, notifier, worker_handle)?;

    logger::info("c7z を正常終了しました");
    Ok(())
}
