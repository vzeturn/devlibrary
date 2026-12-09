//! Host checks before anything is installed. Each probe is a trait; a probe that cannot run is
//! reported as such, never read as "fine".

use std::path::Path;

use super::{EdgeError, code};

/// Free RAM needed (4 GiB).
pub const MIN_RAM_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Free disk needed on the data drive (20 GiB).
pub const MIN_DISK_BYTES: u64 = 20 * 1024 * 1024 * 1024;
/// Oldest Windows build (Windows Server 2016 / 10 1607).
pub const MIN_BUILD: u32 = 14393;
/// The port the edge serves on.
pub const EDGE_PORT: u16 = 443;

/// The process that holds a port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortOwner {
    /// Process id.
    pub pid: u32,
    /// Image name.
    pub process: String,
}

/// What a port probe found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortState {
    /// Nobody listens.
    Free,
    /// Someone does; the owner when it could be found.
    Busy(Option<PortOwner>),
}

/// Port probe.
pub trait PortProbe {
    /// State of `port`.
    fn state(&self, port: u16) -> Result<PortState, String>;
}

/// Memory and disk probe.
pub trait HostProbe {
    /// Free physical memory in bytes.
    fn free_ram(&self) -> Result<u64, String>;
    /// Free bytes on the drive that holds `path`.
    fn free_disk(&self, path: &Path) -> Result<u64, String>;
}

/// OS probe.
pub trait OsProbe {
    /// The Windows build number; `None` when this is not Windows.
    fn windows_build(&self) -> Result<Option<u32>, String>;
}

fn gib(b: u64) -> String {
    format!("{}.{} GB", b >> 30, ((b % (1 << 30)) * 10) >> 30)
}

/// Runs every check and returns all failures (empty = go).
pub fn run(
    port: &dyn PortProbe,
    host: &dyn HostProbe,
    os: &dyn OsProbe,
    data: &Path,
) -> Vec<EdgeError> {
    let mut out = Vec::new();
    match port.state(EDGE_PORT) {
        Ok(PortState::Free) => {}
        Ok(PortState::Busy(Some(o))) => out.push(EdgeError::new(
            code::PORT_443_BUSY,
            format!("port 443 is in use by {} (pid {})", o.process, o.pid),
        )),
        Ok(PortState::Busy(None)) => out.push(EdgeError::new(
            code::PORT_443_BUSY,
            "port 443 is in use; the owning process could not be found",
        )),
        Err(e) => out.push(EdgeError::new(code::PROBE_FAILED, format!("port 443: {e}"))),
    }
    match host.free_ram() {
        Ok(r) if r < MIN_RAM_BYTES => out.push(EdgeError::new(
            code::HOST_TOO_SMALL,
            format!("{} free RAM, 4 GB needed", gib(r)),
        )),
        Ok(_) => {}
        Err(e) => out.push(EdgeError::new(code::PROBE_FAILED, format!("free RAM: {e}"))),
    }
    match host.free_disk(data) {
        Ok(d) if d < MIN_DISK_BYTES => out.push(EdgeError::new(
            code::HOST_TOO_SMALL,
            format!("{} free disk, 20 GB needed", gib(d)),
        )),
        Ok(_) => {}
        Err(e) => out.push(EdgeError::new(
            code::PROBE_FAILED,
            format!("free disk: {e}"),
        )),
    }
    match os.windows_build() {
        Ok(Some(b)) if b >= MIN_BUILD => {}
        Ok(Some(b)) => out.push(EdgeError::new(
            code::OS_UNSUPPORTED,
            format!("Windows build {b}, {MIN_BUILD} or later needed"),
        )),
        Ok(None) => out.push(EdgeError::new(
            code::OS_UNSUPPORTED,
            "not Windows: the edge runs on Windows only",
        )),
        Err(e) => out.push(EdgeError::new(code::PROBE_FAILED, format!("OS build: {e}"))),
    }
    out
}

/// The pid listening on `port` in `netstat -ano` text.
pub fn parse_netstat(text: &str, port: u16) -> Option<u32> {
    let suffix = format!(":{port}");
    text.lines().find_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        (f.len() >= 5 && f[0].eq_ignore_ascii_case("TCP") && f[1].ends_with(&suffix))
            .then(|| {
                f[3].eq_ignore_ascii_case("LISTENING")
                    .then(|| f[4].parse().ok())
            })
            .flatten()
            .flatten()
    })
}

/// The image name of the first CSV row of `tasklist /FO CSV /NH`.
pub fn parse_tasklist(text: &str) -> Option<String> {
    let line = text.lines().find(|l| l.starts_with('"'))?;
    line.trim_start_matches('"')
        .split('"')
        .next()
        .map(str::to_string)
        .filter(|n| !n.is_empty())
}
