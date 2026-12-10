//! P-256 through Windows CNG (`bcrypt.dll`).
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use dl_winos::dll::{Library, Search};

use super::keys::{KeyPair, Keys, SystemKeys};

type Handle = *mut c_void;
type OpenProvider = unsafe extern "system" fn(*mut Handle, *const u16, *const u16, u32) -> i32;
type CloseProvider = unsafe extern "system" fn(Handle, u32) -> i32;
type GeneratePair = unsafe extern "system" fn(Handle, *mut Handle, u32, u32) -> i32;
type FinalizePair = unsafe extern "system" fn(Handle, u32) -> i32;
type ExportKey =
    unsafe extern "system" fn(Handle, Handle, *const u16, *mut u8, u32, *mut u32, u32) -> i32;
type ImportPair =
    unsafe extern "system" fn(Handle, Handle, *const u16, *mut Handle, *const u8, u32, u32) -> i32;
type SignHash = unsafe extern "system" fn(
    Handle,
    *const c_void,
    *const u8,
    u32,
    *mut u8,
    u32,
    *mut u32,
    u32,
) -> i32;
type DestroyKey = unsafe extern "system" fn(Handle) -> i32;

/// `BCRYPT_ECDSA_PRIVATE_P256_MAGIC`.
const MAGIC: u32 = 0x3253_4345;
/// Header (magic, key length), then x, y and d.
const BLOB: usize = 8 + 3 * 32;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn check(what: &str, status: i32) -> Result<(), String> {
    if status >= 0 {
        Ok(())
    } else {
        Err(format!("{what}: NTSTATUS 0x{status:08x}"))
    }
}

struct Cng {
    library: Library,
    provider: Handle,
}

impl Cng {
    fn open() -> Result<Cng, String> {
        let library = Library::open("bcrypt.dll", Search::System32)
            .map_err(|e| format!("bcrypt.dll: {e}"))?;
        let mut cng = Cng {
            library,
            provider: null_mut(),
        };
        let open: OpenProvider = cng.symbol("BCryptOpenAlgorithmProvider")?;
        let algorithm = wide("ECDSA_P256");
        // SAFETY: the signature matches the export; the name is NUL-terminated and the
        // handle pointer is valid for the call.
        let status = unsafe { open(&mut cng.provider, algorithm.as_ptr(), null(), 0) };
        check("BCryptOpenAlgorithmProvider", status)?;
        Ok(cng)
    }

    fn symbol<F: Copy>(&self, name: &str) -> Result<F, String> {
        // SAFETY: every caller names the type alias that matches the export of that name, and
        // uses the pointer only while `self` keeps the library loaded.
        unsafe { self.library.symbol(name) }.map_err(|e| format!("{name}: {e}"))
    }
}

impl Drop for Cng {
    fn drop(&mut self) {
        if self.provider.is_null() {
            return;
        }
        if let Ok(close) = self.symbol::<CloseProvider>("BCryptCloseAlgorithmProvider") {
            // SAFETY: the handle came from BCryptOpenAlgorithmProvider and is closed once.
            unsafe { close(self.provider, 0) };
        }
    }
}

struct Key<'a> {
    cng: &'a Cng,
    handle: Handle,
}

impl Drop for Key<'_> {
    fn drop(&mut self) {
        if self.handle.is_null() {
            return;
        }
        if let Ok(destroy) = self.cng.symbol::<DestroyKey>("BCryptDestroyKey") {
            // SAFETY: the handle is a live key of this provider and is destroyed once.
            unsafe { destroy(self.handle) };
        }
    }
}

impl Keys for SystemKeys {
    fn generate(&self) -> Result<KeyPair, String> {
        let cng = Cng::open()?;
        let make: GeneratePair = cng.symbol("BCryptGenerateKeyPair")?;
        let finalize: FinalizePair = cng.symbol("BCryptFinalizeKeyPair")?;
        let export: ExportKey = cng.symbol("BCryptExportKey")?;
        let mut key = Key {
            cng: &cng,
            handle: null_mut(),
        };
        // SAFETY: the provider is open and the handle pointer is valid.
        let status = unsafe { make(cng.provider, &mut key.handle, 256, 0) };
        check("BCryptGenerateKeyPair", status)?;
        // SAFETY: the handle is the unfinished key made above.
        check("BCryptFinalizeKeyPair", unsafe { finalize(key.handle, 0) })?;
        let kind = wide("ECCPRIVATEBLOB");
        let mut blob = [0u8; BLOB];
        let mut written = 0u32;
        // SAFETY: the buffer holds BLOB bytes, which is the size passed in.
        let status = unsafe {
            export(
                key.handle,
                null_mut(),
                kind.as_ptr(),
                blob.as_mut_ptr(),
                BLOB as u32,
                &mut written,
                0,
            )
        };
        check("BCryptExportKey", status)?;
        if written as usize != BLOB {
            return Err(format!("BCryptExportKey: {written} bytes"));
        }
        let part = |i: usize| {
            let mut out = [0; 32];
            out.copy_from_slice(&blob[8 + i * 32..8 + (i + 1) * 32]);
            out
        };
        Ok(KeyPair {
            x: part(0),
            y: part(1),
            d: part(2),
        })
    }

    fn sign(&self, pair: &KeyPair, digest: &[u8; 32]) -> Result<[u8; 64], String> {
        let cng = Cng::open()?;
        let import: ImportPair = cng.symbol("BCryptImportKeyPair")?;
        let sign: SignHash = cng.symbol("BCryptSignHash")?;
        let mut blob = Vec::with_capacity(BLOB);
        blob.extend_from_slice(&MAGIC.to_le_bytes());
        blob.extend_from_slice(&32u32.to_le_bytes());
        for part in [&pair.x, &pair.y, &pair.d] {
            blob.extend_from_slice(part);
        }
        let kind = wide("ECCPRIVATEBLOB");
        let mut key = Key {
            cng: &cng,
            handle: null_mut(),
        };
        // SAFETY: the blob is BLOB bytes long, which is the size passed in.
        let status = unsafe {
            import(
                cng.provider,
                null_mut(),
                kind.as_ptr(),
                &mut key.handle,
                blob.as_ptr(),
                BLOB as u32,
                0,
            )
        };
        check("BCryptImportKeyPair", status)?;
        let mut signature = [0u8; 64];
        let mut written = 0u32;
        // SAFETY: digest and output buffers are valid for the lengths passed; ECDSA takes no
        // padding info.
        let status = unsafe {
            sign(
                key.handle,
                null(),
                digest.as_ptr(),
                32,
                signature.as_mut_ptr(),
                64,
                &mut written,
                0,
            )
        };
        check("BCryptSignHash", status)?;
        if written != 64 {
            return Err(format!("BCryptSignHash: {written} bytes"));
        }
        Ok(signature)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generated_key_signs() {
        let key = SystemKeys.generate().expect("generate");
        assert_ne!(key.d, [0; 32]);
        assert_ne!(SystemKeys.sign(&key, &[7; 32]).expect("sign"), [0; 64]);
    }
}
