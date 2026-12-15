//! C ABI for the Worker: one entry point, `dl_call`, over a length-framed UTF-8 request, so the
//! host side stays a few lines. No wasm-bindgen, no imports. All decisions live in [`crate::call`].
#![allow(unsafe_code)]

use std::cell::RefCell;

thread_local! {
    /// The last answer; the host reads it through [`dl_result`] right after `dl_call`.
    static OUT: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Allocates `len` zeroed bytes in wasm memory for the host to fill; free with [`dl_free`].
#[unsafe(no_mangle)]
pub extern "C" fn dl_alloc(len: usize) -> *mut u8 {
    Box::into_raw(vec![0u8; len].into_boxed_slice()).cast()
}

/// Frees a buffer from [`dl_alloc`] (same `len`).
///
/// # Safety
/// `ptr` must come from `dl_alloc(len)` and not be freed twice.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_free(ptr: *mut u8, len: usize) {
    // SAFETY: the caller guarantees ptr/len came from dl_alloc, which leaked exactly this boxed slice.
    drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) });
}

/// Runs operation `op` over the framed request at `ptr..ptr+len`; returns the answer's byte length.
///
/// # Safety
/// `ptr..ptr+len` must be a live buffer from `dl_alloc`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_call(op: u32, ptr: *const u8, len: usize) -> usize {
    // SAFETY: guaranteed by the caller.
    let frame = unsafe { std::slice::from_raw_parts(ptr, len) };
    let answer = crate::call::run(op, frame);
    let n = answer.len();
    OUT.with(|o| *o.borrow_mut() = answer);
    n
}

/// Address of the last answer written by [`dl_call`]; valid until the next call.
#[unsafe(no_mangle)]
pub extern "C" fn dl_result() -> *const u8 {
    OUT.with(|o| o.borrow().as_ptr())
}
