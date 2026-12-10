//! The real probes and tools. Only meaningful on the Windows store host; not run in tests.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::install::Tools;
use super::preflight::{
    HostProbe, OsProbe, PortOwner, PortProbe, PortState, parse_netstat, parse_tasklist,
};
use super::secrets::Secret;
use super::upgrade::{Database, Health};
use super::{
    API_LOCAL_PORT, EdgeError, Layout, PG_DATABASE, PG_PORT, ROLE_APP, ROLE_MIG, code, io_err,
};

fn run_text(prog: &str, args: &[&str]) -> Result<String, String> {
    let o = Command::new(prog)
        .args(args)
        .output()
        .map_err(|e| format!("{prog}: {e}"))?;
    if !o.status.success() {
        return Err(format!("{prog} exited with {}", o.status));
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

pub(crate) fn powershell(script: &str) -> Result<String, String> {
    run_text(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-Command", script],
    )
}

/// Real host probes.
#[derive(Debug, Default)]
pub struct Host;

impl PortProbe for Host {
    fn state(&self, port: u16) -> Result<PortState, String> {
        if TcpListener::bind(("0.0.0.0", port)).is_ok() {
            return Ok(PortState::Free);
        }
        let owner = run_text("netstat", &["-ano"])
            .ok()
            .and_then(|t| parse_netstat(&t, port))
            .map(|pid| PortOwner {
                pid,
                process: run_text(
                    "tasklist",
                    &["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"],
                )
                .ok()
                .and_then(|t| parse_tasklist(&t))
                .unwrap_or_else(|| "unknown".to_string()),
            });
        Ok(PortState::Busy(owner))
    }
}

impl HostProbe for Host {
    fn free_ram(&self) -> Result<u64, String> {
        // Total visible memory (the 4 GB rule is about the machine), in KB.
        let t = powershell("(Get-CimInstance Win32_OperatingSystem).TotalVisibleMemorySize")?;
        let kb: u64 = t
            .trim()
            .parse()
            .map_err(|_| format!("unexpected RAM answer: {}", t.trim()))?;
        Ok(kb * 1024)
    }
    fn free_disk(&self, path: &Path) -> Result<u64, String> {
        let drive = path
            .to_string_lossy()
            .chars()
            .next()
            .filter(|c| c.is_ascii_alphabetic())
            .ok_or_else(|| format!("no drive letter in {}", path.display()))?;
        let t = powershell(&format!(
            "(New-Object System.IO.DriveInfo '{drive}').AvailableFreeSpace"
        ))?;
        t.trim()
            .parse()
            .map_err(|_| format!("unexpected disk answer: {}", t.trim()))
    }
}

impl OsProbe for Host {
    fn windows_build(&self) -> Result<Option<u32>, String> {
        if !cfg!(windows) {
            return Ok(None);
        }
        let t = powershell("[Environment]::OSVersion.Version.Build")?;
        t.trim()
            .parse()
            .map(Some)
            .map_err(|_| format!("unexpected build: {}", t.trim()))
    }
}

fn pg_bin(l: &Layout, exe: &str) -> std::path::PathBuf {
    l.pgsql().join("bin").join(exe)
}

/// Runs a child with the password in its environment only; stdin optional.
fn run_child(
    code_: &'static str,
    mut cmd: Command,
    password: Option<&Secret>,
    stdin: Option<&str>,
) -> Result<(), EdgeError> {
    if let Some(p) = password {
        cmd.env("PGPASSWORD", p.expose());
    }
    cmd.stdout(Stdio::null()).stderr(Stdio::piped());
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = cmd.spawn().map_err(|e| io_err(code_, "start tool", e))?;
    if let (Some(text), Some(mut si)) = (stdin, child.stdin.take()) {
        si.write_all(text.as_bytes())
            .map_err(|e| io_err(code_, "write stdin", e))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| io_err(code_, "wait tool", e))?;
    if out.status.success() {
        return Ok(());
    }
    // stderr of these tools does not echo passwords or connection strings.
    let err = String::from_utf8_lossy(&out.stderr);
    Err(EdgeError::new(
        code_,
        format!("{}: {}", out.status, err.trim()),
    ))
}

/// Install tools over zip extraction and the EDB binaries.
#[derive(Debug)]
pub struct RealTools;

impl Tools for RealTools {
    fn extract(&self, zip: &Path, dest: &Path) -> Result<(), EdgeError> {
        let f =
            std::fs::File::open(zip).map_err(|e| io_err(code::INSTALL_FAILED, "open zip", e))?;
        let mut a = dl_zip::ZipArchive::new(f)
            .map_err(|e| EdgeError::new(code::INSTALL_FAILED, format!("zip: {e}")))?;
        a.extract_to(dest, &dl_zip::ExtractLimits::default())
            .map_err(|e| EdgeError::new(code::INSTALL_FAILED, format!("unzip: {e}")))
    }

    fn initdb(&self, l: &Layout, mig: &Secret) -> Result<(), EdgeError> {
        let pw = l.secrets().join("initdb.pw");
        std::fs::write(&pw, mig.expose()).map_err(|e| io_err(code::INSTALL_FAILED, "pwfile", e))?;
        let _ = crate::identity::restrict_file(&pw);
        let mut c = Command::new(pg_bin(l, "initdb.exe"));
        c.arg("-D")
            .arg(l.pgdata())
            .args(["-U", ROLE_MIG, "-A", "scram-sha-256", "-E", "UTF8"]);
        c.arg(format!("--pwfile={}", pw.display()));
        let r = run_child(code::INSTALL_FAILED, c, None, None);
        let gone = std::fs::remove_file(&pw);
        r?;
        gone.map_err(|e| io_err(code::INSTALL_FAILED, "remove pwfile", e))
    }

    fn provision(&self, l: &Layout, mig: &Secret, app: &Secret) -> Result<(), EdgeError> {
        // The SQL (with the app password) goes through stdin, never argv. Hex only: no quoting risk.
        let sql = format!(
            "CREATE ROLE {ROLE_APP} LOGIN PASSWORD '{}';\nCREATE DATABASE {PG_DATABASE} OWNER {ROLE_MIG};\n",
            app.expose()
        );
        let mut c = Command::new(pg_bin(l, "psql.exe"));
        c.args([
            "-h",
            "localhost",
            "-p",
            &PG_PORT.to_string(),
            "-U",
            ROLE_MIG,
            "-d",
            "postgres",
        ]);
        c.args(["-v", "ON_ERROR_STOP=1", "-q", "-f", "-"]);
        run_child(code::INSTALL_FAILED, c, Some(mig), Some(&sql))
    }
}

/// pg_dump, pg_restore and the release's own migrator.
pub struct RealDb<'a> {
    /// Layout.
    pub layout: &'a Layout,
    /// Migration role password.
    pub mig: Secret,
}

impl Database for RealDb<'_> {
    fn dump(&self, file: &Path) -> Result<(), EdgeError> {
        let mut c = Command::new(pg_bin(self.layout, "pg_dump.exe"));
        c.args([
            "-h",
            "localhost",
            "-p",
            &PG_PORT.to_string(),
            "-U",
            ROLE_MIG,
            "-Fc",
            "-f",
        ]);
        c.arg(file).arg(PG_DATABASE);
        run_child(code::BACKUP_FAILED, c, Some(&self.mig), None)
    }

    fn restore(&self, file: &Path) -> Result<(), EdgeError> {
        let mut c = Command::new(pg_bin(self.layout, "pg_restore.exe"));
        c.args([
            "-h",
            "localhost",
            "-p",
            &PG_PORT.to_string(),
            "-U",
            ROLE_MIG,
        ]);
        c.args(["--clean", "--if-exists", "-d", PG_DATABASE])
            .arg(file);
        run_child(code::ROLLBACK_FAILED, c, Some(&self.mig), None)
    }

    fn migrate(&self, release: &Path) -> Result<(), EdgeError> {
        let mut c = Command::new(self.layout.dotnet().join("dotnet.exe"));
        c.arg(release.join("MM.PdaOrder.Api.dll"))
            .arg("--migrate-only");
        c.env("DOTNET_ROOT", self.layout.dotnet());
        // The connection string reaches the child through its environment only.
        c.env(
            "Postgres__ConnectionString",
            format!(
                "Host=localhost;Port={PG_PORT};Database={PG_DATABASE};Username={ROLE_MIG};Password={}",
                self.mig.expose()
            ),
        );
        run_child(code::INSTALL_FAILED, c, None, None)
    }
}

/// Polls `GET /health/ready` on the loopback port.
#[derive(Debug, Default)]
pub struct HttpHealth;

fn ready_once() -> bool {
    let Ok(mut s) = TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], API_LOCAL_PORT)),
        Duration::from_secs(2),
    ) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let req = "GET /health/ready HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
    if s.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 64];
    let n = s.read(&mut buf).unwrap_or(0);
    String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200")
}

impl Health for HttpHealth {
    fn wait_ready(&self, secs: u64) -> bool {
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            if ready_once() {
                return true;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        false
    }
}
