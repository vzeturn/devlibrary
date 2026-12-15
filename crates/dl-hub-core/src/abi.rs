//! Plain C ABI for the Worker: numbers in and out, strings and ramps through buffers the host
//! allocates with [`dl_alloc`]. No wasm-bindgen, no imports.
#![allow(unsafe_code)]

use crate::lanes::{self, Bump, RampStep};
use crate::version;

/// Bytes of one ramp step in a host buffer: two little-endian f64 (after_hours, percent).
const STEP_BYTES: usize = 16;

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

/// # Safety
/// `ptr..ptr+len` must be a live buffer from `dl_alloc`.
unsafe fn text<'a>(ptr: *const u8, len: usize) -> std::borrow::Cow<'a, str> {
    // SAFETY: guaranteed by the caller.
    String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(ptr, len) })
}

/// `rolloutBucket` over the UTF-8 text `agent|product|version` (the host joins it).
///
/// # Safety
/// `ptr..ptr+len` must be a live buffer from `dl_alloc`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_rollout_bucket(ptr: *const u8, len: usize) -> u32 {
    // SAFETY: forwarded from the caller.
    let t = unsafe { text(ptr, len) };
    lanes::rollout_bucket_joined(&t)
}

/// `inRollout` over the same joined text; 1 when the bucket is below `min(percent, 100)`.
///
/// # Safety
/// `ptr..ptr+len` must be a live buffer from `dl_alloc`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_in_rollout(ptr: *const u8, len: usize, percent: f64) -> u32 {
    // SAFETY: forwarded from the caller.
    let t = unsafe { text(ptr, len) };
    u32::from(lanes::in_rollout_joined(&t, percent))
}

/// `parseRamp`: writes up to `cap` steps (16 bytes each) to `out` and returns the step count.
///
/// # Safety
/// Both buffers must be live buffers from `dl_alloc`; `out` holds `cap * 16` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_parse_ramp(
    ptr: *const u8,
    len: usize,
    out: *mut u8,
    cap: usize,
) -> usize {
    // SAFETY: forwarded from the caller.
    let t = unsafe { text(ptr, len) };
    let steps = lanes::parse_ramp(&t);
    // SAFETY: out holds cap * STEP_BYTES bytes (caller contract).
    let buf = unsafe { std::slice::from_raw_parts_mut(out, cap * STEP_BYTES) };
    for (i, s) in steps.iter().take(cap).enumerate() {
        buf[i * STEP_BYTES..i * STEP_BYTES + 8].copy_from_slice(&s.after_hours.to_le_bytes());
        buf[i * STEP_BYTES + 8..(i + 1) * STEP_BYTES].copy_from_slice(&s.percent.to_le_bytes());
    }
    steps.len()
}

/// `offeredPercent` for a non-major bump (0 major, 1 minor, 2 patch, 3 initial); NaN for a major.
///
/// # Safety
/// `ramp..ramp+count*16` must be a live buffer of little-endian f64 pairs.
#[unsafe(no_mangle)]
#[allow(clippy::chunks_exact_to_as_chunks, unknown_lints)]
pub unsafe extern "C" fn dl_offered_percent(
    bump: u32,
    ramp: *const u8,
    count: usize,
    elapsed: f64,
    ceiling: f64,
) -> f64 {
    // SAFETY: forwarded from the caller.
    let raw = unsafe { std::slice::from_raw_parts(ramp, count * STEP_BYTES) };
    let f = |b: &[u8]| f64::from_le_bytes(b.try_into().unwrap_or([0; 8]));
    let steps: Vec<RampStep> = raw
        .chunks_exact(STEP_BYTES)
        .map(|c| RampStep {
            after_hours: f(&c[..8]),
            percent: f(&c[8..]),
        })
        .collect();
    let bump = match bump {
        0 => Bump::Major,
        1 => Bump::Minor,
        2 => Bump::Patch,
        _ => Bump::Initial,
    };
    lanes::offered_percent(bump, &steps, elapsed, ceiling).unwrap_or(f64::NAN)
}

/// `bumpOf`: `has_cur` 0 means no stable. Returns 0 major, 1 minor, 2 patch, 3 initial.
///
/// # Safety
/// Both ranges must be live buffers from `dl_alloc`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_bump_of(
    has_cur: u32,
    a: *const u8,
    a_len: usize,
    b: *const u8,
    b_len: usize,
) -> u32 {
    // SAFETY: forwarded from the caller.
    let (a, b) = unsafe { (text(a, a_len), text(b, b_len)) };
    match lanes::bump_of((has_cur != 0).then_some(&*a), &b) {
        Bump::Major => 0,
        Bump::Minor => 1,
        Bump::Patch => 2,
        Bump::Initial => 3,
    }
}

/// `compareVersions`: -1, 0 or 1.
///
/// # Safety
/// Both ranges must be live buffers from `dl_alloc`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_compare_versions(
    a: *const u8,
    a_len: usize,
    b: *const u8,
    b_len: usize,
) -> i32 {
    // SAFETY: forwarded from the caller.
    let (a, b) = unsafe { (text(a, a_len), text(b, b_len)) };
    version::compare_versions(&a, &b)
}
