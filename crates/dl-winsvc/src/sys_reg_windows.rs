//! Win32 registry calls for [`crate::svckey`]. Besides `sys_windows.rs`, the only file in the
//! crate that contains `unsafe` (kept apart so that file does not grow further).
#![allow(unsafe_code)]

use core::ffi::c_void;
use core::ptr;

use crate::Error;
use crate::svckey::KeyValue;
use crate::wide::to_wide;

type Hkey = *mut c_void;

/// `HKEY_LOCAL_MACHINE` (the predefined handle 0x80000002, sign-extended).
const HKLM: isize = 0x8000_0002_u32 as i32 as isize;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_CREATED_NEW_KEY: u32 = 1;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegCreateKeyExW(
        key: Hkey,
        sub_key: *const u16,
        reserved: u32,
        class: *const u16,
        options: u32,
        sam: u32,
        security: *const c_void,
        result: *mut Hkey,
        disposition: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        key: Hkey,
        name: *const u16,
        reserved: u32,
        kind: u32,
        data: *const u8,
        len: u32,
    ) -> i32;
    fn RegCloseKey(key: Hkey) -> i32;
}

struct Key(Hkey);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: self.0 is an open key from RegCreateKeyExW, closed exactly once here.
        unsafe { RegCloseKey(self.0) };
    }
}

fn win32(op: &'static str, rc: i32) -> Error {
    Error::Win32 {
        op,
        code: rc as u32,
    }
}

/// Creates `HKLM\<path>` when it is missing and writes `values` into it. Returns
/// `false`, writing nothing, when the key already existed.
pub(crate) fn create_key_if_missing(
    path: &str,
    values: &[(&'static str, KeyValue)],
) -> Result<bool, Error> {
    let path = to_wide(path)?;
    let mut raw: Hkey = ptr::null_mut();
    let mut disposition = 0u32;
    // SAFETY: path is NUL-terminated; raw and disposition are valid out pointers; NULL class and
    // security mean defaults (the key inherits the Services key's ACL).
    let rc = unsafe {
        RegCreateKeyExW(
            HKLM as Hkey,
            path.as_ptr(),
            0,
            ptr::null(),
            0,
            KEY_SET_VALUE,
            ptr::null(),
            &mut raw,
            &mut disposition,
        )
    };
    if rc != 0 {
        return Err(win32("RegCreateKeyExW", rc));
    }
    let key = Key(raw);
    if disposition != REG_CREATED_NEW_KEY {
        return Ok(false);
    }
    for (name, value) in values {
        let (kind, data) = match value {
            KeyValue::Dword(v) => (REG_DWORD, v.to_le_bytes().to_vec()),
            KeyValue::Sz(s) => (REG_SZ, wide_bytes(s)?),
            KeyValue::ExpandSz(s) => (REG_EXPAND_SZ, wide_bytes(s)?),
        };
        let name = to_wide(name)?;
        let len = u32::try_from(data.len()).map_err(|_| Error::InvalidInput("registry value"))?;
        // SAFETY: key is open with KEY_SET_VALUE; name is NUL-terminated; data holds len bytes.
        let rc = unsafe { RegSetValueExW(key.0, name.as_ptr(), 0, kind, data.as_ptr(), len) };
        if rc != 0 {
            return Err(win32("RegSetValueExW", rc));
        }
    }
    Ok(true)
}

/// A string as REG_SZ data: UTF-16LE with its terminating NUL.
fn wide_bytes(s: &str) -> Result<Vec<u8>, Error> {
    Ok(to_wide(s)?.iter().flat_map(|c| c.to_le_bytes()).collect())
}
