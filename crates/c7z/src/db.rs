use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use rusqlite::{Connection, ErrorCode, OptionalExtension, TransactionBehavior, params};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveStatus {
    Ok,
    Skipped,
}

impl ArchiveStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Skipped => "skipped",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ArchiveRecord {
    pub path: String,
    pub size: i64,
    pub mtime: i64,
    pub volume_serial: i64,
    pub file_id: [u8; 16],
    pub status: ArchiveStatus,
    pub error_message: Option<String>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryRecord {
    pub inner_path: String,
    pub size: i64,
    pub mtime: Option<i64>,
    pub ctime: Option<i64>,
    pub attributes: i64,
}

pub struct Database {
    conn: Connection,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)
            .with_context(|| format!("SQLite DB を開けません: {}", path.display()))?;
        let db = Self { conn };
        db.configure_and_migrate()?;
        Ok(db)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("インメモリ DB を開けません")?;
        let db = Self { conn };
        db.configure_and_migrate()?;
        Ok(db)
    }

    fn configure_and_migrate(&self) -> Result<()> {
        self.conn
            .execute_batch(
                "
                PRAGMA foreign_keys = ON;
                PRAGMA journal_mode = WAL;
                PRAGMA busy_timeout = 5000;

                CREATE TABLE IF NOT EXISTS archives (
                    id            INTEGER PRIMARY KEY AUTOINCREMENT,
                    path          TEXT NOT NULL UNIQUE,
                    size          INTEGER NOT NULL,
                    mtime         INTEGER NOT NULL,
                    volume_serial INTEGER NOT NULL,
                    file_id       BLOB NOT NULL,
                    status        TEXT NOT NULL CHECK (status IN ('ok', 'skipped')),
                    error_message TEXT,
                    updated_at    INTEGER NOT NULL
                );

                CREATE TABLE IF NOT EXISTS entries (
                    id         INTEGER PRIMARY KEY AUTOINCREMENT,
                    archive_id INTEGER NOT NULL REFERENCES archives(id) ON DELETE CASCADE,
                    inner_path TEXT NOT NULL,
                    size       INTEGER NOT NULL,
                    mtime      INTEGER,
                    ctime      INTEGER,
                    attributes INTEGER NOT NULL
                );

                CREATE INDEX IF NOT EXISTS idx_entries_archive_id
                    ON entries(archive_id);

                CREATE TABLE IF NOT EXISTS volumes (
                    volume_serial  INTEGER PRIMARY KEY,
                    drive_letter   TEXT NOT NULL,
                    usn_journal_id INTEGER,
                    last_usn       INTEGER
                );
                ",
            )
            .context("SQLite の初期設定・スキーマ作成に失敗しました")?;
        Ok(())
    }

    /// DB に登録されている全アーカイブの `(id, path)` を取得する。
    pub fn list_archive_ids_and_paths(&self) -> Result<Vec<(i64, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, path FROM archives")
            .context("archives 一覧クエリの準備に失敗しました")?;
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .context("archives 一覧の取得に失敗しました")?;

        let mut result = Vec::new();
        for row in rows {
            result.push(row?);
        }
        Ok(result)
    }

    /// 指定した ID のアーカイブを 1 トランザクション（`BEGIN IMMEDIATE`）で削除する。
    /// `ON DELETE CASCADE` により紐づく `entries` も同時削除される。
    pub fn delete_archives_by_ids(&mut self, ids: &[i64]) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("削除トランザクションの開始に失敗しました")?;

        let mut deleted = 0usize;
        {
            let mut stmt = tx
                .prepare_cached("DELETE FROM archives WHERE id = ?1")
                .context("archives 削除ステートメントの準備に失敗しました")?;
            for &id in ids {
                deleted += stmt.execute(params![id])?;
            }
        }

        tx.commit()
            .context("削除トランザクションのコミットに失敗しました")?;
        Ok(deleted)
    }

    /// 同一 `path`・`size`・`mtime` の確定済みレコードが既に存在するか確認する。
    pub fn is_archive_up_to_date(&self, path: &str, size: i64, mtime: i64) -> Result<bool> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT 1 FROM archives WHERE path = ?1 AND size = ?2 AND mtime = ?3 LIMIT 1",
            )
            .context("更新確認クエリの準備に失敗しました")?;
        let exists: Option<i64> = stmt
            .query_row(params![path, size, mtime], |row| row.get(0))
            .optional()
            .context("更新確認クエリの実行に失敗しました")?;
        Ok(exists.is_some())
    }

    /// 1 アーカイブ分の `archives` と `entries` を 1 トランザクション（`BEGIN IMMEDIATE`）で原子登録する。
    pub fn upsert_archive(
        &mut self,
        record: &ArchiveRecord,
        entries: &[EntryRecord],
    ) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("登録トランザクションの開始に失敗しました")?;

        tx.execute("DELETE FROM archives WHERE path = ?1", params![record.path])
            .context("既存 archive レコードの削除に失敗しました")?;

        tx.execute(
            "INSERT INTO archives (
                path, size, mtime, volume_serial, file_id, status, error_message, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                record.path,
                record.size,
                record.mtime,
                record.volume_serial,
                &record.file_id[..],
                record.status.as_str(),
                record.error_message,
                record.updated_at,
            ],
        )
        .context("archives への INSERT に失敗しました")?;

        let archive_id = tx.last_insert_rowid();

        if !entries.is_empty() {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT INTO entries (
                        archive_id, inner_path, size, mtime, ctime, attributes
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )
                .context("entries INSERT ステートメントの準備に失敗しました")?;
            for entry in entries {
                stmt.execute(params![
                    archive_id,
                    entry.inner_path,
                    entry.size,
                    entry.mtime,
                    entry.ctime,
                    entry.attributes,
                ])
                .context("entries への INSERT に失敗しました")?;
            }
        }

        tx.commit()
            .context("登録トランザクションのコミットに失敗しました")?;
        Ok(())
    }

    /// `.efu` 出力対象のエントリ（`status = 'ok'` のアーカイブに紐づく全件）をストリーミング走査する。
    pub fn for_each_efu_row<F>(&self, mut f: F) -> Result<usize>
    where
        F: FnMut(&str, &str, i64, Option<i64>, Option<i64>, i64) -> Result<()>,
    {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT a.path, e.inner_path, e.size, e.mtime, e.ctime, e.attributes
                 FROM entries e
                 INNER JOIN archives a ON a.id = e.archive_id
                 WHERE a.status = 'ok'
                 ORDER BY a.path, e.inner_path",
            )
            .context("EFU 出力クエリの準備に失敗しました")?;

        let mut rows = stmt
            .query([])
            .context("EFU 出力クエリの実行に失敗しました")?;

        let mut count = 0usize;
        while let Some(row) = rows.next().context("EFU 行の読み取りに失敗しました")? {
            let archive_path: String = row.get(0)?;
            let inner_path: String = row.get(1)?;
            let size: i64 = row.get(2)?;
            let mtime: Option<i64> = row.get(3)?;
            let ctime: Option<i64> = row.get(4)?;
            let attributes: i64 = row.get(5)?;

            f(&archive_path, &inner_path, size, mtime, ctime, attributes)?;
            count += 1;
        }

        Ok(count)
    }
}

/// 現在の UNIX タイムスタンプ（秒）を返す。
pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// エラー原因に SQLite のロック競合（`SQLITE_BUSY` / `SQLITE_LOCKED`）が含まれるか判定する。
pub fn is_sqlite_busy(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        if let Some(rusqlite::Error::SqliteFailure(sqlite_err, _)) =
            cause.downcast_ref::<rusqlite::Error>()
        {
            matches!(
                sqlite_err.code,
                ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked
            )
        } else {
            false
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_archive(path: &str, size: i64, mtime: i64) -> ArchiveRecord {
        ArchiveRecord {
            path: path.to_string(),
            size,
            mtime,
            volume_serial: 0x1234_5678,
            file_id: [1u8; 16],
            status: ArchiveStatus::Ok,
            error_message: None,
            updated_at: 1_700_000_000,
        }
    }

    #[test]
    fn upsert_check_and_cascade_delete() {
        let mut db = Database::open_in_memory().unwrap();
        let rec = sample_archive(r"C:\test\a.7z", 1024, 133_000_000_000_000_000);
        let entries = vec![
            EntryRecord {
                inner_path: r"dir\file1.txt".to_string(),
                size: 100,
                mtime: Some(133_000_000_000_000_000),
                ctime: None,
                attributes: 32,
            },
            EntryRecord {
                inner_path: "dir".to_string(),
                size: 0,
                mtime: None,
                ctime: None,
                attributes: 16,
            },
        ];

        db.upsert_archive(&rec, &entries).unwrap();
        assert!(
            db.is_archive_up_to_date(r"C:\test\a.7z", 1024, 133_000_000_000_000_000)
                .unwrap()
        );
        assert!(
            !db.is_archive_up_to_date(r"C:\test\a.7z", 2048, 133_000_000_000_000_000)
                .unwrap()
        );

        let entry_count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM entries", [], |r| r.get(0))
            .unwrap();
        assert_eq!(entry_count, 2);

        // 再登録で古い entries が置き換わること
        let updated = sample_archive(r"C:\test\a.7z", 2048, 133_000_000_000_000_001);
        db.upsert_archive(&updated, &entries[..1]).unwrap();
        let entry_count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM entries", [], |r| r.get(0))
            .unwrap();
        assert_eq!(entry_count, 1);

        // 削除時に ON DELETE CASCADE で entries も消えること
        let list = db.list_archive_ids_and_paths().unwrap();
        assert_eq!(list.len(), 1);
        let deleted = db.delete_archives_by_ids(&[list[0].0]).unwrap();
        assert_eq!(deleted, 1);

        let entry_count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM entries", [], |r| r.get(0))
            .unwrap();
        assert_eq!(entry_count, 0);
    }
}
