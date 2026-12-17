#![windows_subsystem = "windows"]

mod archive;
mod config;
mod error;
mod launcher;
mod path_resolver;

use std::process::ExitCode;

use crate::error::P7zError;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => ExitCode::from(err.exit_code()),
    }
}

fn run() -> Result<(), P7zError> {
    let target_arg = parse_single_arg()?;
    let settings = config::load_settings()?;
    let target = path_resolver::resolve_launch_target(&target_arg)?;
    if settings.explorer {
        launcher::launch_explorer(&target.archive_path, &target.sub_folders)?;
    } else {
        let seven_zip_fm_path = settings.seven_zip_fm_path.as_deref().ok_or_else(|| {
            P7zError::Config("7zfm_path is required when explorer is false".to_string())
        })?;
        launcher::launch_7zfm(seven_zip_fm_path, &target.full_path)?;
    }
    Ok(())
}

fn parse_single_arg() -> Result<String, P7zError> {
    let mut args = std::env::args_os();
    let _program = args.next();

    let first = args
        .next()
        .ok_or_else(|| P7zError::InvalidArgs("missing target path argument".to_string()))?;

    if args.next().is_some() {
        return Err(P7zError::InvalidArgs(
            "expected exactly one argument".to_string(),
        ));
    }

    let target = first
        .into_string()
        .map_err(|_| P7zError::InvalidArgs("argument is not valid UTF-8".to_string()))?;

    if target.trim().is_empty() {
        return Err(P7zError::InvalidArgs(
            "target path argument must not be empty".to_string(),
        ));
    }

    Ok(target)
}

#[cfg(test)]
mod integration_tests {
    use std::fs;
    use std::path::Path;

    use sevenz_rust2::compress_to_path;

    use crate::path_resolver::resolve_for_launch;

    #[test]
    fn resolve_real_7z_archive_entries() {
        let temp = tempfile::tempdir().unwrap();
        let src_dir = temp.path().join("src");
        fs::create_dir_all(src_dir.join("hogehoge")).unwrap();
        fs::create_dir_all(src_dir.join("folder.with.dot")).unwrap();
        fs::write(src_dir.join("hogehoge").join("test.pdf"), b"%PDF-1.4").unwrap();
        fs::write(src_dir.join("root_file.txt"), b"root").unwrap();
        fs::write(src_dir.join("no_ext_file"), b"noext").unwrap();
        fs::write(
            src_dir.join("folder.with.dot").join("inside.txt"),
            b"inside",
        )
        .unwrap();

        let archive_path = temp.path().join("hoge.7z");
        compress_to_path(&src_dir, &archive_path).unwrap();

        // 1. 末尾が .7z の場合はそのまま
        let direct = resolve_for_launch(&archive_path.to_string_lossy()).unwrap();
        assert_eq!(Path::new(&direct), archive_path.as_path());

        // 2. サブフォルダ内のファイル -> 親フォルダ + 末尾 \
        let nested_file_input = format!(r"{}\hogehoge\test.pdf", archive_path.display());
        assert_eq!(
            resolve_for_launch(&nested_file_input).unwrap(),
            format!(r"{}\hogehoge\", archive_path.display())
        );

        // 3. サブフォルダ本体 -> そのまま + 末尾 \
        let folder_input = format!(r"{}\hogehoge", archive_path.display());
        assert_eq!(
            resolve_for_launch(&folder_input).unwrap(),
            format!(r"{}\hogehoge\", archive_path.display())
        );

        // 4. アーカイブ直下のファイル -> アーカイブパス + 末尾 \
        let root_file_input = format!(r"{}\root_file.txt", archive_path.display());
        assert_eq!(
            resolve_for_launch(&root_file_input).unwrap(),
            format!(r"{}\", archive_path.display())
        );

        // 5. ドット付きフォルダ -> フォルダとして判定
        let dot_folder_input = format!(r"{}\folder.with.dot", archive_path.display());
        assert_eq!(
            resolve_for_launch(&dot_folder_input).unwrap(),
            format!(r"{}\folder.with.dot\", archive_path.display())
        );

        // 6. 拡張子なしファイル -> ファイルとして判定
        let no_ext_input = format!(r"{}\no_ext_file", archive_path.display());
        assert_eq!(
            resolve_for_launch(&no_ext_input).unwrap(),
            format!(r"{}\", archive_path.display())
        );

        // 7. 存在しない内部パス -> エラーコード 5
        let missing_input = format!(r"{}\hogehoge\not_found.pdf", archive_path.display());
        let err = resolve_for_launch(&missing_input).unwrap_err();
        assert_eq!(err.exit_code(), 5);
    }
}
