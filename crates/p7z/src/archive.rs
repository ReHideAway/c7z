use std::fs::File;
use std::path::Path;

use sevenz_rust2::{Archive, Password};

use crate::error::P7zError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEntryMeta {
    pub name: String,
    pub is_directory: bool,
}

/// アーカイブ内部パスを比較用に正規化する（`/` 区切り、前後 `/` および重複 `/` を除去）。
pub fn normalize_internal_path(path: &str) -> String {
    path.replace('\\', "/")
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

/// `.7z` ファイルのヘッダーを読み込み、指定された内部パスがファイルかフォルダかを判定する。
pub fn detect_entry_kind(archive_path: &Path, internal_path: &str) -> Result<EntryKind, P7zError> {
    let mut file = File::open(archive_path).map_err(|e| {
        P7zError::ArchiveHeader(format!("failed to open {}: {e}", archive_path.display()))
    })?;

    let password = Password::empty();
    let archive = Archive::read(&mut file, &password).map_err(|e| {
        P7zError::ArchiveHeader(format!(
            "failed to read 7z header of {}: {e}",
            archive_path.display()
        ))
    })?;

    let entries: Vec<ArchiveEntryMeta> = archive
        .files
        .iter()
        .map(|entry| ArchiveEntryMeta {
            name: entry.name().to_string(),
            is_directory: entry.is_directory(),
        })
        .collect();

    detect_entry_kind_from_entries(&entries, internal_path)
}

/// ヘッダーエントリ一覧から対象パスの種別を判定する。
/// まず完全一致で判定し、一致しない場合のみ大文字・小文字を区別しないフォールバックを行う。
pub fn detect_entry_kind_from_entries(
    entries: &[ArchiveEntryMeta],
    internal_path: &str,
) -> Result<EntryKind, P7zError> {
    let target = normalize_internal_path(internal_path);
    if target.is_empty() {
        return Ok(EntryKind::Directory);
    }

    let normalized_entries: Vec<(String, bool)> = entries
        .iter()
        .map(|e| (normalize_internal_path(&e.name), e.is_directory))
        .collect();

    if let Some(kind) = find_kind(&normalized_entries, &target, false) {
        return Ok(kind);
    }

    if let Some(kind) = find_kind(&normalized_entries, &target, true) {
        return Ok(kind);
    }

    Err(P7zError::EntryNotFound(target))
}

fn find_kind(
    normalized_entries: &[(String, bool)],
    target: &str,
    case_insensitive: bool,
) -> Option<EntryKind> {
    let target_cmp = if case_insensitive {
        target.to_lowercase()
    } else {
        target.to_string()
    };
    let prefix_cmp = format!("{target_cmp}/");

    let mut matched_file = false;
    let mut matched_implicit_dir = false;

    for (entry_name, is_dir) in normalized_entries {
        let entry_cmp = if case_insensitive {
            entry_name.to_lowercase()
        } else {
            entry_name.clone()
        };

        if entry_cmp == target_cmp {
            if *is_dir {
                return Some(EntryKind::Directory);
            }
            matched_file = true;
        } else if entry_cmp.starts_with(&prefix_cmp) {
            matched_implicit_dir = true;
        }
    }

    if matched_file {
        Some(EntryKind::File)
    } else if matched_implicit_dir {
        Some(EntryKind::Directory)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entries() -> Vec<ArchiveEntryMeta> {
        vec![
            ArchiveEntryMeta {
                name: "hogehoge".to_string(),
                is_directory: true,
            },
            ArchiveEntryMeta {
                name: "hogehoge/test.pdf".to_string(),
                is_directory: false,
            },
            ArchiveEntryMeta {
                name: "implicit_dir/nested/doc.txt".to_string(),
                is_directory: false,
            },
            ArchiveEntryMeta {
                name: "folder.with.dot".to_string(),
                is_directory: true,
            },
            ArchiveEntryMeta {
                name: "no_ext_file".to_string(),
                is_directory: false,
            },
        ]
    }

    #[test]
    fn detect_explicit_file() {
        let entries = sample_entries();
        assert_eq!(
            detect_entry_kind_from_entries(&entries, r"hogehoge\test.pdf").unwrap(),
            EntryKind::File
        );
    }

    #[test]
    fn detect_explicit_directory() {
        let entries = sample_entries();
        assert_eq!(
            detect_entry_kind_from_entries(&entries, r"hogehoge").unwrap(),
            EntryKind::Directory
        );
        assert_eq!(
            detect_entry_kind_from_entries(&entries, r"hogehoge\").unwrap(),
            EntryKind::Directory
        );
    }

    #[test]
    fn detect_implicit_directory() {
        let entries = sample_entries();
        assert_eq!(
            detect_entry_kind_from_entries(&entries, r"implicit_dir").unwrap(),
            EntryKind::Directory
        );
        assert_eq!(
            detect_entry_kind_from_entries(&entries, r"implicit_dir\nested").unwrap(),
            EntryKind::Directory
        );
    }

    #[test]
    fn detect_dot_folder_and_no_ext_file() {
        let entries = sample_entries();
        assert_eq!(
            detect_entry_kind_from_entries(&entries, "folder.with.dot").unwrap(),
            EntryKind::Directory
        );
        assert_eq!(
            detect_entry_kind_from_entries(&entries, "no_ext_file").unwrap(),
            EntryKind::File
        );
    }

    #[test]
    fn detect_case_insensitive_fallback() {
        let entries = sample_entries();
        assert_eq!(
            detect_entry_kind_from_entries(&entries, r"HOGEHOGE\TEST.PDF").unwrap(),
            EntryKind::File
        );
    }

    #[test]
    fn detect_missing_entry_returns_error() {
        let entries = sample_entries();
        let err = detect_entry_kind_from_entries(&entries, r"hogehoge\missing.pdf").unwrap_err();
        assert_eq!(err.exit_code(), 5);
    }
}
