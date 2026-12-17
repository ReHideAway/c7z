use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use anyhow::{Result, bail};
use windows_sys::Win32::Storage::FileSystem::{
    GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};
use windows_sys::Win32::System::WindowsProgramming::DRIVE_FIXED;

/// ローカル固定かつファイルシステムが NTFS のドライブレター（大文字 'A'..='Z'）を列挙する。
pub fn list_local_ntfs_drives() -> Result<Vec<char>> {
    let mask = unsafe { GetLogicalDrives() };
    if mask == 0 {
        bail!("GetLogicalDrives failed: {}", std::io::Error::last_os_error());
    }

    let mut drives = Vec::new();
    for bit in 0..26u32 {
        if (mask & (1 << bit)) == 0 {
            continue;
        }
        let letter = (b'A' + bit as u8) as char;
        let root = format!("{letter}:\\");
        let wide_root: Vec<u16> = OsStr::new(&root)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let drive_type = unsafe { GetDriveTypeW(wide_root.as_ptr()) };
        if drive_type != DRIVE_FIXED {
            continue;
        }

        let mut fs_name_buf = [0u16; 64];
        let ok = unsafe {
            GetVolumeInformationW(
                wide_root.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs_name_buf.as_mut_ptr(),
                fs_name_buf.len() as u32,
            )
        };
        if ok == 0 {
            continue;
        }

        let nul_pos = fs_name_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(fs_name_buf.len());
        let fs_name = String::from_utf16_lossy(&fs_name_buf[..nul_pos]);
        if fs_name.eq_ignore_ascii_case("NTFS") {
            drives.push(letter);
        }
    }

    Ok(drives)
}

/// Everything 1.4 向けの検索クエリを生成する。
/// 例: drives = ['C', 'D'] -> "<C:\|D:\> file: ext:7z !filelistfilename:?*"
pub fn build_7z_query(drives: &[char]) -> String {
    let scope = if drives.len() == 1 {
        format!("{}:\\", drives[0])
    } else {
        let parts: Vec<String> = drives.iter().map(|d| format!("{d}:\\")).collect();
        format!("<{}>", parts.join("|"))
    };
    format!("{scope} file: ext:7z !filelistfilename:?*")
}

/// 対象ローカル NTFS ドライブ上の実 `.7z` ファイルパスかどうかを検証する。
/// UNC パス（Samba 等）、対象外ドライブ、分割アーカイブ（`.7z.001` 等）を除外する。
/// `.efu` 由来の仮想パスは Everything クエリ（`!filelistfilename:?*`）と `RequestFlags::FileListFileName` で除外するため、
/// 末尾が `.7z` の実フォルダ配下にある実 `.7z` ファイルは対象として許可する。
pub fn is_target_7z_path(path: &str, drives: &[char]) -> bool {
    let bytes = path.as_bytes();
    if bytes.len() < 6 {
        return false;
    }
    if bytes[1] != b':' || bytes[2] != b'\\' {
        return false;
    }
    let drive = (bytes[0] as char).to_ascii_uppercase();
    if !drives.contains(&drive) {
        return false;
    }

    path.to_ascii_lowercase().ends_with(".7z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_single_and_multiple_drives() {
        assert_eq!(
            build_7z_query(&['C']),
            r"C:\ file: ext:7z !filelistfilename:?*"
        );
        assert_eq!(
            build_7z_query(&['C', 'D']),
            r"<C:\|D:\> file: ext:7z !filelistfilename:?*"
        );
    }

    #[test]
    fn filter_paths() {
        let drives = ['C', 'D'];
        assert!(is_target_7z_path(r"C:\archive\test.7z", &drives));
        assert!(is_target_7z_path(r"d:\DATA\TEST.7Z", &drives));
        // UNC (Samba)
        assert!(!is_target_7z_path(r"\\nas\share\test.7z", &drives));
        // 対象外ドライブ
        assert!(!is_target_7z_path(r"E:\external\test.7z", &drives));
        // 分割アーカイブ
        assert!(!is_target_7z_path(r"C:\archive\test.7z.001", &drives));
        // 名前に .7z を含む実フォルダ配下の実 .7z ファイルは許可する
        assert!(is_target_7z_path(r"C:\hoge.7z\foo.7z", &drives));
    }
}
