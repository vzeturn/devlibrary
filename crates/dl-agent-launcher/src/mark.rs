//! Tells a launcher exe from a payload exe (RT-3075). The migration release publishes the
//! launcher with the 2.x payload embedded under the plain release line, so a host already
//! under a launcher sees it as its next "payload". Installing a launcher as the payload would
//! make the launcher supervise itself; both update paths refuse it instead.

/// Present in every exe that links this crate (the launcher) and in no payload. The payload
/// side builds the same bytes at run time (`dl_agent::launcher_env::launcher_mark`), so that
/// the payload exe does not carry them.
pub static LAUNCHER_MARK: [u8; 22] = *b"DL-LAUNCHER-EXE-MARK/1";

/// Whether `bytes` is a launcher exe rather than a payload.
pub fn is_launcher_exe(bytes: &[u8]) -> bool {
    let mark: &[u8] = std::hint::black_box(&LAUNCHER_MARK);
    bytes.windows(mark.len()).any(|w| w == mark)
}
