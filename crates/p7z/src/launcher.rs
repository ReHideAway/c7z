use std::path::Path;
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use crate::error::P7zError;

#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// `7zFM.exe` を別プロセスとして起動し、終了を待たずに返却する。
pub fn launch_7zfm(seven_zip_fm_path: &Path, target_path: &str) -> Result<(), P7zError> {
    let mut cmd = Command::new(seven_zip_fm_path);
    cmd.arg(target_path);

    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    cmd.spawn().map_err(|e| {
        P7zError::LaunchFailed(format!(
            "failed to spawn {} with {:?}: {e}",
            seven_zip_fm_path.display(),
            target_path
        ))
    })?;

    Ok(())
}

/// Windows エクスプローラーでアーカイブ本体またはアーカイブ内部フォルダを開く。
#[cfg(windows)]
pub fn launch_explorer(archive_path: &Path, sub_folders: &[String]) -> Result<(), P7zError> {
    use windows::Win32::UI::Shell::{SEE_MASK_IDLIST, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let _com_guard = win_shell::ComGuard::init()?;
    let target_pidl = win_shell::resolve_explorer_pidl(archive_path, sub_folders)?;

    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_IDLIST,
        lpIDList: target_pidl.as_mut_void(),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };

    unsafe { ShellExecuteExW(&mut sei) }.map_err(|e| {
        P7zError::LaunchFailed(format!(
            "ShellExecuteExW failed for {}: {e}",
            archive_path.display()
        ))
    })?;

    Ok(())
}

#[cfg(windows)]
mod win_shell {
    use std::ffi::c_void;
    use std::path::Path;
    use std::ptr;

    use windows::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        ILCombine, ILFree, IShellFolder, SHBindToObject, SHParseDisplayName,
    };
    use windows::core::HSTRING;

    use crate::error::P7zError;

    pub(super) struct ComGuard(bool);

    impl ComGuard {
        pub(super) fn init() -> Result<Self, P7zError> {
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            if hr.is_ok() {
                Ok(Self(true))
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self(false))
            } else {
                Err(P7zError::LaunchFailed(format!(
                    "CoInitializeEx failed: {hr:?}"
                )))
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    pub(super) struct PidlGuard(*mut ITEMIDLIST);

    impl PidlGuard {
        pub(super) fn as_const_ptr(&self) -> *const ITEMIDLIST {
            self.0 as *const ITEMIDLIST
        }

        pub(super) fn as_mut_void(&self) -> *mut c_void {
            self.0 as *mut c_void
        }
    }

    impl Drop for PidlGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { ILFree(Some(self.0)) };
            }
        }
    }

    /// `.7z` ルートから `sub_folders` を 1 階層ずつ辿り、最終的な絶対 PIDL を返す。
    pub(super) fn resolve_explorer_pidl(
        archive_path: &Path,
        sub_folders: &[String],
    ) -> Result<PidlGuard, P7zError> {
        let archive_hstring = HSTRING::from(archive_path.as_os_str());
        let mut root_pidl: *mut ITEMIDLIST = ptr::null_mut();
        unsafe { SHParseDisplayName(&archive_hstring, None, &mut root_pidl, 0, None) }.map_err(
            |e| {
                P7zError::LaunchFailed(format!(
                    "SHParseDisplayName failed for {}: {e}",
                    archive_path.display()
                ))
            },
        )?;

        if root_pidl.is_null() {
            return Err(P7zError::LaunchFailed(format!(
                "SHParseDisplayName returned null PIDL for {}",
                archive_path.display()
            )));
        }
        let mut current_pidl = PidlGuard(root_pidl);

        for segment in sub_folders {
            let folder: IShellFolder =
                unsafe { SHBindToObject(None, current_pidl.as_const_ptr(), None) }.map_err(
                    |e| {
                        P7zError::LaunchFailed(format!(
                            "SHBindToObject failed while navigating to {:?}: {e}",
                            segment
                        ))
                    },
                )?;

            let segment_hstring = HSTRING::from(segment.as_str());
            let mut child_pidl: *mut ITEMIDLIST = ptr::null_mut();
            let mut attrs: u32 = 0;
            unsafe {
                folder.ParseDisplayName(
                    HWND::default(),
                    None,
                    &segment_hstring,
                    None,
                    &mut child_pidl,
                    &mut attrs,
                )
            }
            .map_err(|e| {
                P7zError::LaunchFailed(format!(
                    "IShellFolder::ParseDisplayName failed for {:?}: {e}",
                    segment
                ))
            })?;

            if child_pidl.is_null() {
                return Err(P7zError::LaunchFailed(format!(
                    "IShellFolder::ParseDisplayName returned null PIDL for {:?}",
                    segment
                )));
            }
            let child_guard = PidlGuard(child_pidl);

            let combined = unsafe {
                ILCombine(
                    Some(current_pidl.as_const_ptr()),
                    Some(child_guard.as_const_ptr()),
                )
            };
            if combined.is_null() {
                return Err(P7zError::LaunchFailed(format!(
                    "ILCombine failed for {:?}",
                    segment
                )));
            }
            current_pidl = PidlGuard(combined);
        }

        Ok(current_pidl)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::fs;

    use sevenz_rust2::compress_to_path;

    use super::win_shell::{ComGuard, resolve_explorer_pidl};

    #[test]
    fn resolve_pidl_for_nested_7z_subfolder() {
        let temp = tempfile::tempdir().unwrap();
        let src_dir = temp.path().join("src");
        fs::create_dir_all(src_dir.join("foo").join("bar")).unwrap();
        fs::write(src_dir.join("foo").join("bar").join("hello.txt"), b"hi").unwrap();

        let archive_path = temp.path().join("hoge.7z");
        compress_to_path(&src_dir, &archive_path).unwrap();

        let _com = ComGuard::init().unwrap();
        let pidl = resolve_explorer_pidl(
            &archive_path,
            &["foo".to_string(), "bar".to_string()],
        )
        .unwrap();
        assert!(!pidl.as_const_ptr().is_null());
    }
}

#[cfg(not(windows))]
pub fn launch_explorer(_archive_path: &Path, _sub_folders: &[String]) -> Result<(), P7zError> {
    Err(P7zError::LaunchFailed(
        "explorer mode is only supported on Windows".to_string(),
    ))
}
