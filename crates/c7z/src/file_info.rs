use std::fs::File;
use std::os::windows::io::AsRawHandle;

use anyhow::{Context, Result, bail};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_BASIC_INFO, FILE_ID_INFO, FileBasicInfo, FileIdInfo, GetFileInformationByHandleEx,
};

/// 開いている単一ファイルハンドルから取得したメタデータ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveFileInfo {
    pub size: i64,
    /// Windows FILETIME 形式（1601-01-01 UTC からの 100ns 単位）
    pub mtime: i64,
    pub volume_serial: i64,
    pub file_id: [u8; 16],
}

/// 既に開いている `File` ハンドルから `size`, `mtime`, `volume_serial`, `file_id` を取得する。
pub fn read_file_info(file: &File) -> Result<ArchiveFileInfo> {
    let meta = file
        .metadata()
        .context("ファイルメタデータの取得に失敗しました")?;
    let size = i64::try_from(meta.len()).context("ファイルサイズが i64 の範囲を超えています")?;

    let handle = file.as_raw_handle() as HANDLE;

    let mut basic_info: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    let ok_basic = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            (&mut basic_info as *mut FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok_basic == 0 {
        bail!(
            "GetFileInformationByHandleEx(FileBasicInfo) に失敗しました: {}",
            std::io::Error::last_os_error()
        );
    }

    let mut id_info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    let ok_id = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            (&mut id_info as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok_id == 0 {
        bail!(
            "GetFileInformationByHandleEx(FileIdInfo) に失敗しました: {}",
            std::io::Error::last_os_error()
        );
    }

    Ok(ArchiveFileInfo {
        size,
        mtime: basic_info.LastWriteTime,
        volume_serial: id_info.VolumeSerialNumber as i64,
        file_id: id_info.FileId.Identifier,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn reads_size_mtime_and_file_id_from_handle() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("c7z_file_info_test_{}.tmp", std::process::id()));
        {
            let mut f = File::create(&path).unwrap();
            f.write_all(b"hello world").unwrap();
        }

        let file = File::open(&path).unwrap();
        let info = read_file_info(&file).unwrap();
        drop(file);
        let _ = std::fs::remove_file(&path);

        assert_eq!(info.size, 11);
        assert!(info.mtime > 0);
        assert_ne!(info.volume_serial, 0);
        assert_ne!(info.file_id, [0u8; 16]);
    }
}
