use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use anyhow::{Result, bail};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows_sys::Win32::System::Threading::CreateMutexW;

const MUTEX_NAME: &str = r"Local\c7z-single-instance";

/// 二重起動防止用の名前付きミューテックスガード。
/// ドロップ時にハンドルをクローズする。
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl SingleInstanceGuard {
    /// ミューテックスを作成する。
    /// 既に別インスタンスが起動中の場合は `Ok(None)` を返す。
    pub fn acquire() -> Result<Option<Self>> {
        let wide_name: Vec<u16> = OsStr::new(MUTEX_NAME)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, wide_name.as_ptr()) };
        if handle.is_null() {
            bail!(
                "CreateMutexW に失敗しました: {}",
                std::io::Error::last_os_error()
            );
        }

        let last_err = unsafe { GetLastError() };
        if last_err == ERROR_ALREADY_EXISTS {
            unsafe {
                CloseHandle(handle);
            }
            return Ok(None);
        }

        Ok(Some(Self { handle }))
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}
