use std::fs::File;
use std::io::{Seek, SeekFrom};

use anyhow::{Context, Result};
use sevenz_rust2::{Archive, Password};

use crate::db::EntryRecord;

const ATTR_DIRECTORY: i64 = 16;
const ATTR_ARCHIVE: i64 = 32;
const FILE_ATTRIBUTE_UNIX_EXTENSION: u32 = 0x8000;

/// `.7z` 内部パスを Windows 形式（`\` 区切り、先頭・末尾の `\` や `.\` を除去）に正規化する。
pub fn normalize_inner_path(raw: &str) -> String {
    let mut normalized = raw.replace('/', "\\");
    while let Some(stripped) = normalized.strip_prefix(".\\") {
        normalized = stripped.to_string();
    }
    normalized = normalized.trim_matches('\\').to_string();
    normalized
}

fn resolve_attributes(has_attrs: bool, raw_attrs: u32, is_dir: bool) -> i64 {
    let default_attr = if is_dir { ATTR_DIRECTORY } else { ATTR_ARCHIVE };
    if !has_attrs || raw_attrs == 0 {
        return default_attr;
    }

    let win_attrs = if (raw_attrs & FILE_ATTRIBUTE_UNIX_EXTENSION) != 0 {
        raw_attrs & 0x7FFF
    } else {
        raw_attrs
    };

    if win_attrs == 0 {
        default_attr
    } else {
        i64::from(win_attrs)
    }
}

/// 既に開いている `.7z` ファイルハンドルからヘッダのみを解析し、内部エントリ一覧を返す。
/// アーカイブ本体の展開は行わない。
pub fn read_7z_entries(file: &mut File) -> Result<Vec<EntryRecord>> {
    file.seek(SeekFrom::Start(0))
        .context("ファイルの先頭へのシークに失敗しました")?;

    let password = Password::empty();
    let archive = Archive::read(file, &password)
        .map_err(|e| anyhow::anyhow!("7z ヘッダ解析に失敗しました: {e}"))?;

    let mut entries = Vec::with_capacity(archive.files.len());
    for entry in &archive.files {
        let inner_path = normalize_inner_path(entry.name());
        if inner_path.is_empty() {
            continue;
        }

        let size = i64::try_from(entry.size()).unwrap_or(i64::MAX);
        let mtime = if entry.has_last_modified_date {
            i64::try_from(u64::from(entry.last_modified_date)).ok()
        } else {
            None
        };
        let ctime = if entry.has_creation_date {
            i64::try_from(u64::from(entry.creation_date)).ok()
        } else {
            None
        };
        let attributes = resolve_attributes(
            entry.has_windows_attributes,
            entry.windows_attributes,
            entry.is_directory(),
        );

        entries.push(EntryRecord {
            inner_path,
            size,
            mtime,
            ctime,
            attributes,
        });
    }

    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_paths() {
        assert_eq!(normalize_inner_path("foo/bar/baz.jpg"), r"foo\bar\baz.jpg");
        assert_eq!(normalize_inner_path("./foo/bar/"), r"foo\bar");
        assert_eq!(normalize_inner_path("/leading/slash.txt"), r"leading\slash.txt");
        assert_eq!(normalize_inner_path("///"), "");
    }

    #[test]
    fn resolves_windows_attributes() {
        assert_eq!(resolve_attributes(false, 0, true), 16);
        assert_eq!(resolve_attributes(false, 0, false), 32);
        assert_eq!(resolve_attributes(true, 0, false), 32);
        assert_eq!(resolve_attributes(true, 0x21, false), 0x21);
        // Unix extension bits only -> fallback to default
        assert_eq!(resolve_attributes(true, 0x81A4_8000, false), 32);
        // Unix extension + Windows dir bit
        assert_eq!(resolve_attributes(true, 0x41ED_8010, true), 16);
    }
}
