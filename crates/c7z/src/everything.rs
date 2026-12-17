use anyhow::{Context, Result, bail};
use everything_ipc::wm::{EverythingClient, RequestFlags, Sort};

use crate::drives::{build_7z_query, is_target_7z_path};

/// Everything 1.4 に IPC 接続し、対象ローカル NTFS ドライブ上の `.7z` パス一覧を更新日時が古い順で取得する。
pub fn fetch_7z_paths(drives: &[char]) -> Result<Vec<String>> {
    if drives.is_empty() {
        return Ok(Vec::new());
    }

    let client = EverythingClient::new()
        .context("Everything 1.4 への IPC 接続に失敗しました。Everything が起動しているか確認してください")?;

    if !client.is_db_loaded() {
        bail!("Everything のデータベースがまだ読み込み中です。完了後に再実行してください");
    }

    let query = build_7z_query(drives);

    let list = client
        .query_wait(&query)
        .request_flags(RequestFlags::FullPathAndFileName | RequestFlags::FileListFileName)
        .sort(Sort::DateModifiedAscending)
        .call()
        .with_context(|| format!("Everything クエリの実行に失敗しました: {query}"))?;

    let mut paths = Vec::with_capacity(list.len());
    for entry in list.iter() {
        if entry
            .get_string(RequestFlags::FileListFileName)
            .is_some_and(|s| !s.is_empty())
        {
            continue;
        }
        let Some(path) = entry.get_string(RequestFlags::FullPathAndFileName) else {
            continue;
        };
        if !is_target_7z_path(&path, drives) {
            continue;
        }
        paths.push(path);
    }

    Ok(paths)
}
