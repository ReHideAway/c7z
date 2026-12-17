use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use windows_sys::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};

use crate::db::Database;

const EFU_HEADER: &str = "Filename,Size,Date Modified,Date Created,Attributes\r\n";
const FILE_ATTRIBUTE_DIRECTORY: i64 = 16;

fn to_wide_null(path: &Path) -> Vec<u16> {
    OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// 1 行分の EFU CSV レコードをフォーマットして書き込む。
fn write_efu_row<W: Write>(
    writer: &mut W,
    archive_path: &str,
    inner_path: &str,
    size: i64,
    mtime: Option<i64>,
    ctime: Option<i64>,
    attributes: i64,
) -> Result<()> {
    writer.write_all(b"\"")?;
    write_csv_escaped(writer, archive_path)?;
    writer.write_all(b"\\")?;
    write_csv_escaped(writer, inner_path)?;
    writer.write_all(b"\",")?;

    let is_dir = (attributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
    if !(is_dir && size == 0) {
        write!(writer, "{size}")?;
    }
    writer.write_all(b",")?;

    if let Some(m) = mtime {
        write!(writer, "{m}")?;
    }
    writer.write_all(b",")?;

    if let Some(c) = ctime {
        write!(writer, "{c}")?;
    }
    writeln!(writer, ",{attributes}\r")?;

    Ok(())
}

fn write_csv_escaped<W: Write>(writer: &mut W, s: &str) -> Result<()> {
    if !s.contains('"') {
        writer.write_all(s.as_bytes())?;
        return Ok(());
    }
    for ch in s.chars() {
        if ch == '"' {
            writer.write_all(b"\"\"")?;
        } else {
            let mut buf = [0u8; 4];
            writer.write_all(ch.encode_utf8(&mut buf).as_bytes())?;
        }
    }
    Ok(())
}

/// 一時ファイルから本ファイルへアトミックに置換する。
/// 他プロセス（Everything 等）が一時的に読み込みロックしている場合は短時間リトライする。
fn atomic_replace(tmp_path: &Path, dst_path: &Path) -> Result<()> {
    let wide_tmp = to_wide_null(tmp_path);
    let wide_dst = to_wide_null(dst_path);

    let mut last_err = None;
    for attempt in 0..5 {
        let ok = unsafe {
            MoveFileExW(
                wide_tmp.as_ptr(),
                wide_dst.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok != 0 {
            return Ok(());
        }
        last_err = Some(std::io::Error::last_os_error());
        if attempt < 4 {
            thread::sleep(Duration::from_millis(100));
        }
    }

    bail!(
        "EFU ファイルのアトミック置換に失敗しました ({} -> {}): {}",
        tmp_path.display(),
        dst_path.display(),
        last_err.unwrap_or_else(|| std::io::Error::other("unknown error"))
    );
}

fn temp_efu_path(dst_path: &Path) -> PathBuf {
    let mut os = dst_path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

/// 自前 DB の全エントリを一時ファイルへ UTF-8 CSV 形式で書き出し、対象 `.efu` へアトミック置換する。
/// 出力したエントリ件数を返す。
pub fn export_efu(db: &Database, dst_path: &Path) -> Result<usize> {
    let tmp_path = temp_efu_path(dst_path);

    let write_result = (|| -> Result<usize> {
        let file = File::create(&tmp_path).with_context(|| {
            format!("一時 EFU ファイルを作成できません: {}", tmp_path.display())
        })?;
        let mut writer = BufWriter::with_capacity(64 * 1024, file);
        writer
            .write_all(EFU_HEADER.as_bytes())
            .context("EFU ヘッダの書き込みに失敗しました")?;

        let count = db.for_each_efu_row(|archive_path, inner_path, size, mtime, ctime, attrs| {
            write_efu_row(
                &mut writer,
                archive_path,
                inner_path,
                size,
                mtime,
                ctime,
                attrs,
            )
        })?;

        writer
            .flush()
            .context("一時 EFU ファイルのフラッシュに失敗しました")?;
        let file = writer
            .into_inner()
            .map_err(|e| anyhow::anyhow!("一時 EFU バッファの確定に失敗しました: {}", e.error()))?;
        file.sync_all()
            .context("一時 EFU ファイルのディスク同期に失敗しました")?;

        Ok(count)
    })();

    let count = match write_result {
        Ok(c) => c,
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    };

    if let Err(err) = atomic_replace(&tmp_path, dst_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{ArchiveRecord, ArchiveStatus, EntryRecord};

    #[test]
    fn exports_utf8_csv_and_atomically_replaces() {
        let mut db = Database::open_in_memory().unwrap();

        let ok_archive = ArchiveRecord {
            path: r"C:\data\test.7z".to_string(),
            size: 500,
            mtime: 133_000_000_000_000_000,
            volume_serial: 1,
            file_id: [1u8; 16],
            status: ArchiveStatus::Ok,
            error_message: None,
            updated_at: 1_700_000_000,
        };
        let entries = vec![
            EntryRecord {
                inner_path: "sub".to_string(),
                size: 0,
                mtime: None,
                ctime: None,
                attributes: 16,
            },
            EntryRecord {
                inner_path: r#"sub\a, "b".txt"#.to_string(),
                size: 123,
                mtime: Some(133_000_000_000_000_000),
                ctime: Some(132_000_000_000_000_000),
                attributes: 32,
            },
        ];
        db.upsert_archive(&ok_archive, &entries).unwrap();

        let skipped_archive = ArchiveRecord {
            path: r"C:\data\broken.7z".to_string(),
            size: 10,
            mtime: 133_000_000_000_000_000,
            volume_serial: 1,
            file_id: [2u8; 16],
            status: ArchiveStatus::Skipped,
            error_message: Some("corrupt".to_string()),
            updated_at: 1_700_000_000,
        };
        db.upsert_archive(&skipped_archive, &[]).unwrap();

        let dir = std::env::temp_dir();
        let efu_path = dir.join(format!("c7z_efu_test_{}.efu", std::process::id()));
        let count = export_efu(&db, &efu_path).unwrap();
        assert_eq!(count, 2);

        let content = fs::read_to_string(&efu_path).unwrap();
        let _ = fs::remove_file(&efu_path);

        let expected = concat!(
            "Filename,Size,Date Modified,Date Created,Attributes\r\n",
            "\"C:\\data\\test.7z\\sub\",,,,16\r\n",
            "\"C:\\data\\test.7z\\sub\\a, \"\"b\"\".txt\",123,133000000000000000,132000000000000000,32\r\n",
        );
        assert_eq!(content, expected);
    }
}
