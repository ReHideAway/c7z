use std::path::{Path, PathBuf};

use crate::archive::{EntryKind, detect_entry_kind, normalize_internal_path};
use crate::error::P7zError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedTarget {
    /// 末尾が `.7z` または `.7z\` のためそのまま渡す
    Direct(String),
    /// 実在する `.7z` アーカイブとその内部パスに分離された対象
    ArchiveEntry {
        archive_path: PathBuf,
        internal_path: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchTarget {
    /// `7zFM.exe` に渡す最終パス文字列
    pub full_path: String,
    /// `.7z` アーカイブ本体のパス（末尾の `\` を除いたパス）
    pub archive_path: PathBuf,
    /// アーカイブ内部で辿るサブフォルダ階層（アーカイブ直下の場合は空）
    pub sub_folders: Vec<String>,
}

/// 入力パスを解析し、起動に必要なターゲット情報（`LaunchTarget`）を構築する。
pub fn resolve_launch_target(raw_path: &str) -> Result<LaunchTarget, P7zError> {
    match split_archive_path(raw_path)? {
        ResolvedTarget::Direct(path) => {
            let archive_str = path.trim_end_matches('\\');
            Ok(LaunchTarget {
                full_path: path.clone(),
                archive_path: PathBuf::from(archive_str),
                sub_folders: Vec::new(),
            })
        }
        ResolvedTarget::ArchiveEntry {
            archive_path,
            internal_path,
        } => {
            let kind = detect_entry_kind(&archive_path, &internal_path)?;
            let full_path = build_target_path(&archive_path, &internal_path, kind);
            let sub_folders = build_sub_folders(&internal_path, kind);
            Ok(LaunchTarget {
                full_path,
                archive_path,
                sub_folders,
            })
        }
    }
}

/// 入力パスを解析し、`7zFM.exe` に渡す最終パスを構築する。
#[cfg(test)]
pub fn resolve_for_launch(raw_path: &str) -> Result<String, P7zError> {
    Ok(resolve_launch_target(raw_path)?.full_path)
}

/// 入力パスを Windows の `\` 区切りに正規化し、`.7z` 本体か内部パスかに分離する。
pub fn split_archive_path(raw_path: &str) -> Result<ResolvedTarget, P7zError> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err(P7zError::InvalidArgs("target path is empty".to_string()));
    }

    let normalized = trimmed.replace('/', "\\");

    if is_direct_7z_path(&normalized) {
        return Ok(ResolvedTarget::Direct(normalized));
    }

    for (idx, ch) in normalized.char_indices() {
        if ch != '\\' {
            continue;
        }
        let candidate = &normalized[..idx];
        if ends_with_7z_ext(candidate) && Path::new(candidate).is_file() {
            let rest = normalized[idx + 1..].trim_start_matches('\\');
            if rest.is_empty() {
                return Ok(ResolvedTarget::Direct(normalized));
            }
            return Ok(ResolvedTarget::ArchiveEntry {
                archive_path: PathBuf::from(candidate),
                internal_path: rest.to_string(),
            });
        }
    }

    Err(P7zError::ArchiveNotFound(normalized))
}

/// 末尾が `.7z` または `.7z\`（大文字・小文字区別なし）であるかを判定する。
pub fn is_direct_7z_path(normalized_path: &str) -> bool {
    let without_trailing_sep = normalized_path.trim_end_matches('\\');
    ends_with_7z_ext(without_trailing_sep)
}

fn ends_with_7z_ext(path: &str) -> bool {
    if path.len() <= 3 {
        return false;
    }
    path.as_bytes()
        .get(path.len() - 3..)
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(b".7z"))
}

/// 判定された種別に基づき、アーカイブ内部で辿るサブフォルダ階層を構築する。
pub fn build_sub_folders(internal_path: &str, kind: EntryKind) -> Vec<String> {
    let norm_internal = normalize_internal_path(internal_path);
    let folder_part = match kind {
        EntryKind::Directory => norm_internal.as_str(),
        EntryKind::File => match norm_internal.rsplit_once('/') {
            Some((parent, _)) => parent,
            None => "",
        },
    };
    if folder_part.is_empty() {
        Vec::new()
    } else {
        folder_part
            .split('/')
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect()
    }
}

/// 判定された種別に基づき `7zFM.exe` に渡す最終パスを構築する。
pub fn build_target_path(archive_path: &Path, internal_path: &str, kind: EntryKind) -> String {
    let archive_str = archive_path
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_string();
    let norm_internal = normalize_internal_path(internal_path);

    match kind {
        EntryKind::Directory => {
            if norm_internal.is_empty() {
                format!("{archive_str}\\")
            } else {
                let win_internal = norm_internal.replace('/', "\\");
                format!("{archive_str}\\{win_internal}\\")
            }
        }
        EntryKind::File => match norm_internal.rsplit_once('/') {
            Some((parent, _)) if !parent.is_empty() => {
                let win_parent = parent.replace('/', "\\");
                format!("{archive_str}\\{win_parent}\\")
            }
            _ => format!("{archive_str}\\"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn direct_7z_path_is_kept_as_is() {
        assert_eq!(
            split_archive_path(r"C:\Foo\bar\hoge.7z").unwrap(),
            ResolvedTarget::Direct(r"C:\Foo\bar\hoge.7z".to_string())
        );
        assert_eq!(
            split_archive_path(r"C:\Foo\bar\HOGE.7Z").unwrap(),
            ResolvedTarget::Direct(r"C:\Foo\bar\HOGE.7Z".to_string())
        );
        assert_eq!(
            split_archive_path(r"C:\Foo\bar\hoge.7z\").unwrap(),
            ResolvedTarget::Direct(r"C:\Foo\bar\hoge.7z\".to_string())
        );
        assert_eq!(
            split_archive_path("C:/Foo/bar/hoge.7z").unwrap(),
            ResolvedTarget::Direct(r"C:\Foo\bar\hoge.7z".to_string())
        );
    }

    #[test]
    fn split_existing_archive_and_internal_path() {
        let dir = tempfile::tempdir().unwrap();
        let archive_file = dir.path().join("hoge.7z");
        fs::write(&archive_file, b"placeholder").unwrap();

        let input = format!(r"{}\hogehoge\test.pdf", archive_file.display());
        let resolved = split_archive_path(&input).unwrap();
        assert_eq!(
            resolved,
            ResolvedTarget::ArchiveEntry {
                archive_path: archive_file,
                internal_path: r"hogehoge\test.pdf".to_string(),
            }
        );
    }

    #[test]
    fn build_target_path_for_file_and_directory() {
        let archive = Path::new(r"C:\Foo\bar\hoge.7z");

        assert_eq!(
            build_target_path(archive, r"hogehoge\test.pdf", EntryKind::File),
            r"C:\Foo\bar\hoge.7z\hogehoge\"
        );
        assert_eq!(
            build_target_path(archive, r"test.pdf", EntryKind::File),
            r"C:\Foo\bar\hoge.7z\"
        );
        assert_eq!(
            build_target_path(archive, r"hogehoge", EntryKind::Directory),
            r"C:\Foo\bar\hoge.7z\hogehoge\"
        );
        assert_eq!(
            build_target_path(archive, r"hogehoge\", EntryKind::Directory),
            r"C:\Foo\bar\hoge.7z\hogehoge\"
        );
        assert_eq!(
            build_target_path(archive, r"a/b/c.pdf", EntryKind::File),
            r"C:\Foo\bar\hoge.7z\a\b\"
        );
    }

    #[test]
    fn build_sub_folders_for_file_and_directory() {
        assert_eq!(
            build_sub_folders(r"hogehoge\test.pdf", EntryKind::File),
            vec!["hogehoge"]
        );
        assert_eq!(
            build_sub_folders(r"test.pdf", EntryKind::File),
            Vec::<String>::new()
        );
        assert_eq!(
            build_sub_folders(r"foo\bar", EntryKind::Directory),
            vec!["foo", "bar"]
        );
        assert_eq!(
            build_sub_folders(r"a/b/c.pdf", EntryKind::File),
            vec!["a", "b"]
        );
    }

    #[test]
    fn missing_archive_returns_error() {
        let err = split_archive_path(r"C:\nonexistent_dir_xyz\no.7z\a.txt").unwrap_err();
        assert_eq!(err.exit_code(), 3);
    }
}
